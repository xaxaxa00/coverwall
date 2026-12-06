use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use clap::{Parser, ValueEnum};
use image::{DynamicImage, ImageBuffer, Rgba};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc},
    thread,
    time::{Duration, Instant},
};

#[derive(Parser, Debug)]
#[command(version, about)]
struct Args {
    #[arg(short, long)] wallpaper: PathBuf,
    #[arg(short, long, default_value_t = 0.75)] strength: f32,
    #[arg(long, value_enum, default_value_t = Effect::Gradient)] effect: Effect,
    #[arg(short, long, default_value_t = 1.5)] duration: f32,
    #[arg(long)] fps: Option<u32>,
    #[arg(long, default_value_t = 4)] debounce: u64,
    #[arg(short, long)] player: Option<String>,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
#[value(rename_all = "kebab-case")]
enum Effect {
    /// Smooth spatial gradient sampled from matching areas of the album cover (default).
    Gradient,
    /// The original uniform palette mapping.
    Uniform,
}

#[derive(Clone, Copy, Debug)] struct Lab { l: f32, a: f32, b: f32 }
fn srgb_linear(v: f32) -> f32 { if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } }
fn linear_srgb(v: f32) -> f32 { let v = v.max(0.0); if v <= 0.0031308 { 12.92*v } else { 1.055*v.powf(1.0/2.4)-0.055 } }
fn rgb_lab(rgb: [f32;3]) -> Lab {
    let r=srgb_linear(rgb[0]); let g=srgb_linear(rgb[1]); let b=srgb_linear(rgb[2]);
    let l=(0.4122214708*r+0.5363325363*g+0.0514459929*b).cbrt();
    let m=(0.2119034982*r+0.6806995451*g+0.1073969566*b).cbrt();
    let s=(0.0883024619*r+0.2817188376*g+0.6299787005*b).cbrt();
    Lab{l:0.2104542553*l+0.7936177850*m-0.0040720468*s,a:1.9779984951*l-2.4285922050*m+0.4505937099*s,b:0.0259040371*l+0.7827717662*m-0.8086757660*s}
}
fn lab_rgb(c: Lab) -> [f32;3] {
    let l=(c.l+0.3963377774*c.a+0.2158037573*c.b).powi(3);
    let m=(c.l-0.1055613458*c.a-0.0638541728*c.b).powi(3);
    let s=(c.l-0.0894841775*c.a-1.2914855480*c.b).powi(3);
    [linear_srgb(4.0767416621*l-3.3077115913*m+0.2309699292*s), linear_srgb(-1.2684380046*l+2.6097574011*m-0.3413193965*s), linear_srgb(-0.0041960863*l-0.7034186147*m+1.7076147010*s)]
}
fn gamut(c: Lab) -> [f32;3] {
    let mut rgb=lab_rgb(c); if rgb.iter().all(|v| (0.0..=1.0).contains(v)) { return rgb; }
    let mut lo=0.0; let mut hi=1.0;
    for _ in 0..12 { let mid=(lo+hi)*0.5; let t=lab_rgb(Lab{l:c.l,a:c.a*mid,b:c.b*mid}); if t.iter().all(|v| (0.0..=1.0).contains(v)) {lo=mid;} else {hi=mid;} }
    rgb=lab_rgb(Lab{l:c.l,a:c.a*lo,b:c.b*lo}); rgb.map(|v|v.clamp(0.0,1.0))
}
fn palette(img: &DynamicImage) -> Vec<Lab> {
    let thumb=img.thumbnail(100,100).to_rgb8();
    let mut samples=Vec::new();
    for p in thumb.pixels() { let rgb=[p[0] as f32/255.0,p[1] as f32/255.0,p[2] as f32/255.0]; let c=rgb_lab(rgb); if c.l>0.13 && c.l<0.97 { samples.push(c); } }
    if samples.is_empty() { return vec![rgb_lab([0.55,0.32,0.75])]; }
    let k=8.min(samples.len()); let mut centers=(0..k).map(|i| samples[i*samples.len()/k]).collect::<Vec<_>>();
    for _ in 0..12 { let mut sums=vec![[0.0f32;4];k]; for c in &samples { let ix=centers.iter().enumerate().min_by(|(_,x),(_,y)| dist(**x,*c).total_cmp(&dist(**y,*c))).unwrap().0; let sat=(c.a*c.a+c.b*c.b).sqrt(); let w=1.0+2.5*sat; sums[ix][0]+=c.l*w; sums[ix][1]+=c.a*w; sums[ix][2]+=c.b*w; sums[ix][3]+=w; } for i in 0..k {if sums[i][3]>0.0 {centers[i]=Lab{l:sums[i][0]/sums[i][3],a:sums[i][1]/sums[i][3],b:sums[i][2]/sums[i][3]};}} }
    centers.into_iter().filter(|c| c.a*c.a+c.b*c.b>0.001).collect()
}
fn best_color(samples: &[Lab]) -> Lab {
    if samples.is_empty() { return rgb_lab([0.55, 0.32, 0.75]); }
    let k=4.min(samples.len());
    let mut centers=(0..k).map(|i|samples[i*samples.len()/k]).collect::<Vec<_>>();
    let mut counts=vec![0usize;k];
    for _ in 0..8 {
        let mut sums=vec![[0.0f32;4];k]; counts.fill(0);
        for c in samples {
            let ix=centers.iter().enumerate().min_by(|(_,a),(_,b)|dist(**a,*c).total_cmp(&dist(**b,*c))).unwrap().0;
            let weight=1.0+2.5*(c.a*c.a+c.b*c.b).sqrt();
            sums[ix][0]+=c.l*weight; sums[ix][1]+=c.a*weight; sums[ix][2]+=c.b*weight; sums[ix][3]+=weight; counts[ix]+=1;
        }
        for i in 0..k { if sums[i][3]>0.0 { centers[i]=Lab{l:sums[i][0]/sums[i][3],a:sums[i][1]/sums[i][3],b:sums[i][2]/sums[i][3]}; } }
    }
    centers.into_iter().enumerate().max_by(|(ia,a),(ib,b)| {
        let score=|i:usize,c:Lab| counts[i] as f32*(0.35+3.0*(c.a*c.a+c.b*c.b).sqrt());
        score(*ia,*a).total_cmp(&score(*ib,*b))
    }).map(|(_,c)|c).unwrap_or_else(||rgb_lab([0.55,0.32,0.75]))
}
fn spatial_palette(img: &DynamicImage) -> Vec<Lab> {
    const GRID:u32=3;
    let thumb=img.thumbnail(96,96).to_rgb8();
    let (w,h)=thumb.dimensions();
    if w==0 || h==0 { return vec![rgb_lab([0.55,0.32,0.75]); (GRID*GRID) as usize]; }
    let mut result=Vec::with_capacity((GRID*GRID) as usize);
    for gy in 0..GRID { for gx in 0..GRID {
        let x0=gx*w/GRID; let x1=(gx+1)*w/GRID; let y0=gy*h/GRID; let y1=(gy+1)*h/GRID;
        let samples=thumb.enumerate_pixels().filter_map(|(x,y,p)| {
            if x<x0 || x>=x1 || y<y0 || y>=y1 { return None; }
            let c=rgb_lab([p[0] as f32/255.0,p[1] as f32/255.0,p[2] as f32/255.0]);
            (c.l>0.13 && c.l<0.97).then_some(c)
        }).collect::<Vec<_>>();
        result.push(best_color(&samples));
    } }
    result
}
fn spatial_color(pal:&[Lab], x:f32, y:f32)->Lab {
    let gx=x.clamp(0.0,1.0)*2.0; let gy=y.clamp(0.0,1.0)*2.0;
    let x0=(gx.floor() as usize).min(1); let y0=(gy.floor() as usize).min(1);
    let tx=gx-x0 as f32; let ty=gy-y0 as f32;
    let at=|xx:usize,yy:usize| pal[yy*3+xx];
    let mix=|a:Lab,b:Lab,t:f32| Lab{l:a.l+(b.l-a.l)*t,a:a.a+(b.a-a.a)*t,b:a.b+(b.b-a.b)*t};
    mix(mix(at(x0,y0),at(x0+1,y0),tx),mix(at(x0,y0+1),at(x0+1,y0+1),tx),ty)
}
fn dist(x: Lab,y: Lab)->f32 {(x.l-y.l).powi(2)+(x.a-y.a).powi(2)+(x.b-y.b).powi(2)}
fn make_lut(pal:&[Lab])->Vec<[f32;3]> {
    const N:usize=33; (0..N*N*N).into_par_iter().map(|i| { let r=(i/(N*N)) as f32/(N-1) as f32; let g=((i/N)%N) as f32/(N-1) as f32; let b=(i%N) as f32/(N-1) as f32; let c=rgb_lab([r,g,b]);
        let mut da=0.0; let mut db=0.0; let mut total=0.0;
        for p in pal { let d=(c.a-p.a).powi(2)+(c.b-p.b).powi(2)+0.025*(c.l-p.l).powi(2); let w=1.0/(d+0.0008).powf(1.35); da+=(p.a-c.a)*w; db+=(p.b-c.b)*w; total+=w; }
        let chroma=(c.a*c.a+c.b*c.b).sqrt(); let amount=(0.48+0.52*(1.0-chroma/0.24).clamp(0.0,1.0)).min(1.0); let mapped=Lab{l:c.l,a:c.a+0.55*amount*da/total,b:c.b+0.55*amount*db/total}; gamut(mapped)
    }).collect()
}
fn lut_sample(lut:&[[f32;3]],rgb:[f32;3])->[f32;3] {
    const N:usize=33; let q=rgb.map(|v|v.clamp(0.0,1.0)*(N-1) as f32); let lo=q.map(|v|v.floor() as usize); let hi=lo.map(|v|(v+1).min(N-1)); let f=[q[0]-lo[0] as f32,q[1]-lo[1] as f32,q[2]-lo[2] as f32]; let at=|r:usize,g:usize,b:usize| lut[r*N*N+g*N+b]; let mut out=[0.0;3];
    for (ir,wr) in [(lo[0],1.0-f[0]),(hi[0],f[0])] {for (ig,wg) in [(lo[1],1.0-f[1]),(hi[1],f[1])] {for (ib,wb) in [(lo[2],1.0-f[2]),(hi[2],f[2])] {let v=at(ir,ig,ib); for c in 0..3 {out[c]+=v[c]*wr*wg*wb;}}}} out
}
fn recolor_uniform(path:&Path, cover:&DynamicImage, strength:f32)->Result<()> {
    let base=image::open(path).with_context(||format!("opening wallpaper {}",path.display()))?.to_rgba8(); let (w,h)=base.dimensions(); let pal=palette(cover); let lut=make_lut(&pal);
    let data:Vec<[u8;4]>=base.as_raw().par_chunks_exact(4).map(|px| { let rgb=[px[0] as f32/255.0,px[1] as f32/255.0,px[2] as f32/255.0]; let m=lut_sample(&lut,rgb); let mut rgba=[0;4]; for c in 0..3 {rgba[c]=((rgb[c]*(1.0-strength)+m[c]*strength)*255.0).round().clamp(0.0,255.0) as u8;} rgba[3]=px[3]; rgba }).collect();
    let mut final_img=ImageBuffer::new(w,h); for (p,v) in final_img.pixels_mut().zip(data) {*p=Rgba(v);} final_img.save("/tmp/coverwall_active.png")?; Ok(())
}
fn recolor_gradient(path:&Path, cover:&DynamicImage, strength:f32)->Result<()> {
    let base=image::open(path).with_context(||format!("opening wallpaper {}",path.display()))?.to_rgba8();
    let (w,h)=base.dimensions(); let pal=spatial_palette(cover);
    let data:Vec<[u8;4]>=base.as_raw().par_chunks_exact(4).enumerate().map(|(i,px)| {
        let x=(i as u32%w) as f32/(w.saturating_sub(1).max(1) as f32);
        let y=(i as u32/w) as f32/(h.saturating_sub(1).max(1) as f32);
        let src=rgb_lab([px[0] as f32/255.0,px[1] as f32/255.0,px[2] as f32/255.0]);
        let target=spatial_color(&pal,x,y);
        let mapped=Lab{l:src.l,a:src.a+(target.a-src.a)*strength,b:src.b+(target.b-src.b)*strength};
        let rgb=gamut(mapped); let mut rgba=[0;4];
        for c in 0..3 {rgba[c]=(rgb[c]*255.0).round().clamp(0.0,255.0) as u8;} rgba[3]=px[3]; rgba
    }).collect();
    let mut final_img=ImageBuffer::new(w,h); for (p,v) in final_img.pixels_mut().zip(data) {*p=Rgba(v);} final_img.save("/tmp/coverwall_active.png")?; Ok(())
}
fn recolor(path:&Path, cover:&DynamicImage, strength:f32, effect:Effect)->Result<()> {
    match effect { Effect::Gradient=>recolor_gradient(path,cover,strength), Effect::Uniform=>recolor_uniform(path,cover,strength) }
}
fn fetch_art(s:&str)->Result<(DynamicImage,String)> {
    let (bytes,key)=if let Some(rest)=s.strip_prefix("data:") {let (meta,data)=rest.split_once(',').ok_or_else(||anyhow!("invalid data URL"))?; if !meta.ends_with(";base64") {bail!("only base64 data URLs are supported");} (base64::engine::general_purpose::STANDARD.decode(data)?,s.to_string())}
    else if s.starts_with("http://")||s.starts_with("https://") {let response=ureq::get(s).call().context("fetching album art")?; (response.into_body().read_to_vec()?,s.to_string())}
    else {let p=if s.starts_with("file://") {url::Url::parse(s)?.to_file_path().map_err(|_|anyhow!("invalid file URL"))?} else {PathBuf::from(s)}; (fs::read(&p).with_context(||format!("reading art {}",p.display()))?,p.to_string_lossy().into_owned())};
    let digest=Sha256::digest(&bytes); let key=format!("{key}:{}",hex(&digest)); Ok((image::load_from_memory(&bytes)?,key))
}
fn hex(b:&[u8])->String { b.iter().map(|v|format!("{v:02x}")).collect() }
fn fps(override_fps:Option<u32>)->u32 { if let Some(v)=override_fps{return v.clamp(1,255)} let out=Command::new("hyprctl").args(["monitors","-j"]).output(); if let Ok(o)=out {if let Ok(v)=serde_json::from_slice::<serde_json::Value>(&o.stdout) {if let Some(arr)=v.as_array(){let focused=arr.iter().find(|m|m["focused"].as_bool()==Some(true)).and_then(|m|m["refreshRate"].as_f64()); let rate=focused.or_else(||arr.iter().filter_map(|m|m["refreshRate"].as_f64()).max_by(f64::total_cmp)); if let Some(r)=rate{return r.round().clamp(1.0,255.0) as u32;}}}} 60 }
fn daemon()->Result<String> { for (name,cmd) in [("awww","awww-daemon"),("swww","swww-daemon")] { if Command::new("pgrep").args(["-x",cmd]).stdout(Stdio::null()).status().map(|s|s.success()).unwrap_or(false){return Ok(name.into())} if Command::new(cmd).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok(){thread::sleep(Duration::from_millis(500)); return Ok(name.into())} } bail!("Neither awww-daemon nor swww-daemon could be started") }
fn apply(path:&str, engine:&str, dur:f32, hz:u32)->Result<()> { let program=if engine=="awww" {"awww"} else {"swww"}; let status=Command::new(program).args(["img",path,"--transition-type","fade","--transition-duration",&dur.to_string(),"--transition-fps",&hz.to_string()]).status().with_context(||format!("running {program} img"))?; if !status.success(){bail!("{program} img returned {status}")} Ok(()) }
fn main()->Result<()> {
    let args=Args::parse(); if !(0.0..=1.0).contains(&args.strength){bail!("--strength must be between 0.0 and 1.0")} if !args.wallpaper.is_file(){bail!("wallpaper not found: {}",args.wallpaper.display())} let engine=daemon()?; let hz=fps(args.fps); apply(args.wallpaper.to_str().ok_or_else(||anyhow!("invalid wallpaper path"))?,&engine,args.duration,hz)?;
    let stopping=Arc::new(AtomicBool::new(false)); let s=stopping.clone(); ctrlc::set_handler(move||s.store(true,Ordering::SeqCst))?;
    let mut c=Command::new("playerctl"); c.args(["--follow","metadata","--format","{{status}}\t{{mpris:artUrl}}"]); if let Some(p)=&args.player {c.arg(format!("--player={p}"));} let mut child=c.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().context("starting playerctl --follow")?; let stdout=child.stdout.take().unwrap(); let (tx,rx)=mpsc::channel::<String>(); thread::spawn(move||{for line in BufReader::new(stdout).lines().flatten(){if tx.send(line).is_err(){break}}});
    let mut last_key=String::new(); let mut last_url=String::new(); let mut pending:Option<Instant>=None; let mut restored=true;
    while !stopping.load(Ordering::SeqCst) { match rx.recv_timeout(Duration::from_millis(250)) { Ok(line)=>{let mut it=line.splitn(2,'\t'); let status=it.next().unwrap_or(""); let art=it.next().unwrap_or("").trim(); if status=="Playing"&&!art.is_empty(){pending=None; restored=false; if art!=last_url {if let Ok((cover,key))=fetch_art(art){last_url=art.to_string(); if key!=last_key {if recolor(&args.wallpaper,&cover,args.strength,args.effect).is_ok(){let _=apply("/tmp/coverwall_active.png",&engine,args.duration,hz); last_key=key;}}}}} else if !restored {pending=Some(Instant::now());}}, Err(mpsc::RecvTimeoutError::Timeout)=>{}, Err(_)=>{if pending.is_none()&&!restored{pending=Some(Instant::now());}} }
        if let Some(t)=pending {if t.elapsed()>=Duration::from_secs(args.debounce){let _=apply(args.wallpaper.to_str().unwrap(),&engine,args.duration,hz); pending=None; restored=true; last_key.clear(); last_url.clear();}}
    }
    let _=child.kill(); let _=child.wait(); Ok(())
}
