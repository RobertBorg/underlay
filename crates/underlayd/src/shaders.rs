//! Metal compiles a shader's source the first time it meets it, 10-50 ms
//! on this GPU, and keeps the result in a cache that later processes find.
//! A guest's frame waits for that compile, so a shader seen for the first
//! time is a stalled frame or several. KosmicKrisp writes every source it
//! compiles into the shader log (`MESA_KK_SHADER_LOG`, Mesa patch 0005);
//! at start underlayd compiles the log and the app's seed set in the
//! background, before the guest asks for them. A shader then costs a cache
//! hit, also after a macOS or Mesa update emptied the cache.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::{
    MTL4Compiler, MTL4CompilerDescriptor, MTL4LibraryDescriptor, MTLCompileOptions, MTLCreateSystemDefaultDevice,
    MTLDevice, MTLLanguageVersion, MTLMathFloatingPointFunctions, MTLMathMode,
};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Compiles at once; Metal's compiler service runs them side by side.
const WORKERS: usize = 4;
/// A compile this long was not in Metal's cache.
const COLD: Duration = Duration::from_millis(4);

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
    let mut files: Vec<PathBuf> = Vec::new();
    let mut names = std::collections::HashSet::new();
    for dir in std::iter::once(log).chain(seeds.iter().map(PathBuf::as_path)) {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if options(&name).is_some() && names.insert(name) {
                files.push(e.path());
            }
        }
    }
    if files.is_empty() {
        return;
    }
    let spawned = std::thread::Builder::new().name("shader warm".into()).spawn(move || warm(files));
    if let Err(e) = spawned {
        log::warn!("shaders: not warmed: {e}");
    }
}

fn warm(files: Vec<PathBuf>) {
    let started = Instant::now();
    let Some(device) = MTLCreateSystemDefaultDevice() else { return };
    let next = AtomicUsize::new(0);
    let cold = AtomicUsize::new(0);
    let failed = Mutex::new(0usize);
    std::thread::scope(|s| {
        for _ in 0..WORKERS {
            s.spawn(|| {
                let Ok(compiler) = device.newCompilerWithDescriptor_error(&MTL4CompilerDescriptor::new()) else {
                    return;
                };
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = files.get(i) else { break };
                    objc2::rc::autoreleasepool(|_| {
                        let t = Instant::now();
                        if compile(&compiler, path).is_none() {
                            *failed.lock().unwrap() += 1;
                        } else if t.elapsed() >= COLD {
                            cold.fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
            });
        }
    });
    log::info!(
        "shaders: {} warmed in {} ms, {} not cached before, {} failed",
        files.len(),
        started.elapsed().as_millis(),
        cold.load(Ordering::Relaxed),
        failed.lock().unwrap()
    );
}

fn compile(compiler: &Retained<ProtocolObject<dyn MTL4Compiler>>, path: &Path) -> Option<()> {
    let name = path.file_name()?.to_str()?;
    let (version, math, fp) = options(name)?;
    let src = std::fs::read_to_string(path).ok()?;
    let opts = MTLCompileOptions::new();
    opts.setLanguageVersion(MTLLanguageVersion(version));
    opts.setMathMode(MTLMathMode(math));
    opts.setMathFloatingPointFunctions(MTLMathFloatingPointFunctions(fp));
    let desc = MTL4LibraryDescriptor::new();
    desc.setSource(Some(&NSString::from_str(&src)));
    desc.setOptions(Some(&opts));
    compiler.newLibraryWithDescriptor_error(&desc).ok().map(|_| ())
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
}
