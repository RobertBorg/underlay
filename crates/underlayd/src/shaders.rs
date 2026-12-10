//! Metal compiles a shader's source the first time it meets it, 5-50 ms
//! on this GPU, then a render pipeline of two of them, some 10 ms more, and
//! keeps both in a cache that later processes find. A guest's frame waits
//! for those compiles, so a shader seen for the first time is a stalled
//! frame or several. KosmicKrisp writes every source it compiles and the
//! recipe of every pipeline into the shader log (`MESA_KK_SHADER_LOG`, Mesa
//! patches 0005 and 0009); at start underlayd compiles the log and the
//! app's seed set in the background, before the guest asks for them. A
//! pipeline then costs a cache hit, also after a macOS or Mesa update
//! emptied the cache.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::{
    MTL4Compiler, MTL4CompilerDescriptor, MTL4FunctionDescriptor, MTL4LibraryDescriptor,
    MTL4LibraryFunctionDescriptor, MTL4PipelineDescriptor, MTL4RenderPipelineDescriptor, MTLCompileOptions,
    MTLCreateSystemDefaultDevice, MTLDevice, MTLLanguageVersion, MTLLibrary, MTLMathFloatingPointFunctions,
    MTLMathMode, MTLPixelFormat, MTLPrimitiveTopologyClass,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Compiles at once; Metal's compiler service runs them side by side.
const WORKERS: usize = 8;
/// A compile this long was not in Metal's cache.
const COLD: Duration = Duration::from_millis(4);

/// KosmicKrisp's own count of what it compiled and what the guest's draws
/// waited for (Mesa patch 0008 adds to these as it happens), in the order
/// of `underlay_proto::Stats`.
static COMPILES: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// Has KosmicKrisp count into `COMPILES`. Call while single-threaded,
/// before the guest's GPU starts.
pub fn count() {
    // SAFETY: no other threads yet; Mesa reads these at its first pipeline.
    unsafe {
        std::env::set_var("MESA_KK_COMPILE_STATS", format!("{:x}", COMPILES.as_ptr() as usize));
        // A page new to the guest brings its pipelines in a burst, and the
        // draw that waits for the last of them waits for all the pool has
        // not reached: as many at once as the driver allows.
        if std::env::var_os("MESA_KK_COMPILE_THREADS").is_none() {
            std::env::set_var("MESA_KK_COMPILE_THREADS", "8");
        }
    }
}

/// Tells the app of the counts whenever they changed, four times a second
/// at most, on a thread of its own.
pub fn report(agent: &'static crate::agent::Agent) {
    let spawned = std::thread::Builder::new().name("shader stats".into()).spawn(move || {
        let mut sent = [0u64; 6];
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let now: [u64; 6] = std::array::from_fn(|i| COMPILES[i].load(Ordering::Relaxed));
            if now != sent {
                sent = now;
                agent.stats(underlay_proto::Stats::from_fields(now));
            }
        }
    });
    if let Err(e) = spawned {
        log::warn!("shaders: compiles not reported: {e}");
    }
}

/// The options a logged source was compiled with, from its file name:
/// `HASH-VERSION-MATHMODE-FPFUNCTIONS.metal`, version in hex.
fn options(name: &str) -> Option<(usize, isize, isize)> {
    let stem = name.strip_suffix(".metal")?;
    let mut parts = stem.split('-').skip(1);
    let version = usize::from_str_radix(parts.next()?, 16).ok()?;
    let math = parts.next()?.parse().ok()?;
    let fp = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((version, math, fp))
}

/// Points KosmicKrisp's shader log at `log` and compiles what `log` and
/// `seeds` hold on background threads. Call while single-threaded, before
/// the guest's GPU starts.
pub fn start(log: &Path, seeds: &[PathBuf]) {
    if let Err(e) = std::fs::create_dir_all(log) {
        log::warn!("shaders: {}: {e}; not logged or warmed", log.display());
        return;
    }
    // SAFETY: no other threads yet; Mesa reads it when it compiles.
    unsafe { std::env::set_var("MESA_KK_SHADER_LOG", log) };
    // By name: the log's own first, then the seeds'.
    let mut sources: HashMap<String, PathBuf> = HashMap::new();
    let mut pipelines: HashMap<String, PathBuf> = HashMap::new();
    for dir in std::iter::once(log).chain(seeds.iter().map(PathBuf::as_path)) {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if options(&name).is_some() {
                sources.entry(name).or_insert_with(|| e.path());
            } else if name.ends_with(".pipeline") {
                pipelines.entry(name).or_insert_with(|| e.path());
            }
        }
    }
    if sources.is_empty() {
        return;
    }
    let pipelines: Vec<PathBuf> = pipelines.into_values().collect();
    let spawned =
        std::thread::Builder::new().name("shader warm".into()).spawn(move || warm(&sources, &pipelines));
    if let Err(e) = spawned {
        log::warn!("shaders: not warmed: {e}");
    }
}

/// Runs `one` over `items` on `WORKERS` threads, a compiler each; returns
/// how many were not in Metal's cache and how many failed.
fn each<T: Sync>(
    device: &Retained<ProtocolObject<dyn MTLDevice>>,
    items: &[T],
    one: impl Fn(&Retained<ProtocolObject<dyn MTL4Compiler>>, &T) -> Option<()> + Sync,
) -> (usize, usize) {
    let next = AtomicUsize::new(0);
    let cold = AtomicUsize::new(0);
    let failed = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..WORKERS {
            s.spawn(|| {
                let Ok(compiler) = device.newCompilerWithDescriptor_error(&MTL4CompilerDescriptor::new()) else {
                    return;
                };
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    objc2::rc::autoreleasepool(|_| {
                        let t = Instant::now();
                        if one(&compiler, item).is_none() {
                            failed.fetch_add(1, Ordering::Relaxed);
                        } else if t.elapsed() >= COLD {
                            cold.fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
            });
        }
    });
    (cold.load(Ordering::Relaxed), failed.load(Ordering::Relaxed))
}

fn warm(sources: &HashMap<String, PathBuf>, pipelines: &[PathBuf]) {
    let started = Instant::now();
    let Some(device) = MTLCreateSystemDefaultDevice() else { return };
    let files: Vec<&PathBuf> = sources.values().collect();
    let (cold, failed) = each(&device, &files, |compiler, path| library(compiler, path).map(|_| ()));
    log::info!(
        "shaders: {} warmed in {} ms, {} not cached before, {} failed",
        files.len(),
        started.elapsed().as_millis(),
        cold,
        failed
    );
    if pipelines.is_empty() {
        return;
    }
    // The libraries are in Metal's cache by now, so each pipeline's two
    // cost little to make again here.
    let started = Instant::now();
    let (cold, failed) = each(&device, pipelines, |compiler, path| pipeline(compiler, path, sources));
    log::info!(
        "shaders: {} pipelines warmed in {} ms, {} not cached before, {} failed",
        pipelines.len(),
        started.elapsed().as_millis(),
        cold,
        failed
    );
}

/// The language version KosmicKrisp tries first on every source, with
/// exact arithmetic, because Metal compiles it several times faster than
/// the newest (Mesa patch 0007); `MESA_KK_MSL_FIRST` names another, or 0
/// for none. A source logged under a newer version is warmed the way the
/// driver will now ask for it, and as logged only if that fails.
fn first_version() -> usize {
    let parse = |v: String| {
        let v = v.trim();
        v.strip_prefix("0x").map_or_else(|| v.parse().ok(), |h| usize::from_str_radix(h, 16).ok())
    };
    std::env::var("MESA_KK_MSL_FIRST").ok().and_then(parse).unwrap_or(0x20004)
}

fn library(
    compiler: &Retained<ProtocolObject<dyn MTL4Compiler>>,
    path: &Path,
) -> Option<Retained<ProtocolObject<dyn MTLLibrary>>> {
    let name = path.file_name()?.to_str()?;
    let (version, math, fp) = options(name)?;
    let src = NSString::from_str(&std::fs::read_to_string(path).ok()?);
    let build = |version: usize, math: isize| {
        let opts = MTLCompileOptions::new();
        opts.setLanguageVersion(MTLLanguageVersion(version));
        opts.setMathMode(MTLMathMode(math));
        opts.setMathFloatingPointFunctions(MTLMathFloatingPointFunctions(fp));
        let desc = MTL4LibraryDescriptor::new();
        desc.setSource(Some(&src));
        desc.setOptions(Some(&opts));
        compiler.newLibraryWithDescriptor_error(&desc).ok()
    };
    let first = first_version();
    if first > 0 && first < version {
        if let Some(lib) = build(first, MTLMathMode::Safe.0) {
            return Some(lib);
        }
    }
    build(version, math)
}

/// A logged pipeline: `vs NAME ENTRY` and `fs NAME ENTRY` (a logged
/// source's file name and its entry point), then `topology`,
/// `amplification`, `samples`, `rasterization` with a number each, and
/// `color INDEX FORMAT` for each colour attachment, as Metal numbers them.
#[derive(Debug, Default, PartialEq, Eq)]
struct Recipe {
    vs: (String, String),
    fs: (String, String),
    topology: usize,
    amplification: usize,
    samples: usize,
    rasterization: bool,
    colors: Vec<(usize, usize)>,
}

impl Recipe {
    fn parse(text: &str) -> Option<Recipe> {
        let mut r = Recipe { amplification: 1, samples: 1, rasterization: true, ..Recipe::default() };
        for line in text.lines() {
            let mut w = line.split(' ');
            let mut number = || w.next().and_then(|v| v.parse::<usize>().ok());
            match line.split(' ').next()? {
                "vs" | "fs" => {
                    let mut w = line.split(' ').skip(1);
                    let pair = (w.next()?.to_owned(), w.next()?.to_owned());
                    if line.starts_with("vs") { r.vs = pair } else { r.fs = pair }
                }
                "topology" => r.topology = { number(); number()? },
                "amplification" => r.amplification = { number(); number()? },
                "samples" => r.samples = { number(); number()? },
                "rasterization" => r.rasterization = { number(); number()? != 0 },
                "color" => {
                    number();
                    let index = number()?;
                    r.colors.push((index, number()?));
                }
                // A newer driver's line: not a pipeline this one can make
                // the same.
                _ => return None,
            }
        }
        (!r.vs.0.is_empty() && !r.fs.0.is_empty() && r.colors.iter().all(|c| c.0 < 8)).then_some(r)
    }
}

fn pipeline(
    compiler: &Retained<ProtocolObject<dyn MTL4Compiler>>,
    path: &Path,
    sources: &HashMap<String, PathBuf>,
) -> Option<()> {
    let r = Recipe::parse(&std::fs::read_to_string(path).ok()?)?;
    let function = |(name, entry): &(String, String)| {
        let lib = library(compiler, sources.get(name)?)?;
        let f = MTL4LibraryFunctionDescriptor::new();
        f.setName(Some(&NSString::from_str(entry)));
        f.setLibrary(Some(&lib));
        Some(f)
    };
    let (vs, fs) = (function(&r.vs)?, function(&r.fs)?);
    let desc = MTL4RenderPipelineDescriptor::new();
    let vs: &MTL4FunctionDescriptor = &vs;
    let fs: &MTL4FunctionDescriptor = &fs;
    desc.setVertexFunctionDescriptor(Some(vs));
    desc.setFragmentFunctionDescriptor(Some(fs));
    desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass(r.topology));
    desc.setRasterizationEnabled(r.rasterization);
    // SAFETY: plain setters of NSUInteger properties the descriptor has.
    unsafe {
        let _: () = objc2::msg_send![&*desc, setMaxVertexAmplificationCount: r.amplification];
        let _: () = objc2::msg_send![&*desc, setRasterSampleCount: r.samples];
    }
    let colors = desc.colorAttachments();
    for &(index, format) in &r.colors {
        // SAFETY: the index is below the eight attachments there are.
        unsafe { colors.objectAtIndexedSubscript(index) }.setPixelFormat(MTLPixelFormat(format));
    }
    let desc: &MTL4PipelineDescriptor = &desc;
    compiler.newRenderPipelineStateWithDescriptor_compilerTaskOptions_error(desc, None).ok().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::options;

    #[test]
    fn names() {
        assert_eq!(options("0011aabb-40001-2-0.metal"), Some((0x40001, 2, 0)));
        assert_eq!(options("0011aabb-40000-2-0.metal"), Some((0x40000, 2, 0)));
        assert_eq!(options(".shader.Ab12Cd"), None);
        assert_eq!(options("0011aabb-zz-2-0.metal"), None);
        assert_eq!(options("0011aabb-40000-2.metal"), None);
    }

    #[test]
    fn recipes() {
        let text = "vs aa-20004-0-0.metal main_entrypoint\nfs bb-20004-0-0.metal main_entrypoint\ntopology 3\n\
                    amplification 1\nsamples 4\nrasterization 1\ncolor 0 80\ncolor 2 70\n";
        let r = super::Recipe::parse(text).unwrap();
        assert_eq!(r.vs, ("aa-20004-0-0.metal".into(), "main_entrypoint".into()));
        assert_eq!((r.topology, r.amplification, r.samples, r.rasterization), (3, 1, 4, true));
        assert_eq!(r.colors, vec![(0, 80), (2, 70)]);
        assert_eq!(super::Recipe::parse("vs a b\nfs c d\nblend 1\n"), None);
        assert_eq!(super::Recipe::parse("vs a b\ntopology 3\n"), None);
        assert_eq!(super::Recipe::parse("vs a b\nfs c d\ncolor 9 80\n"), None);
    }
}
