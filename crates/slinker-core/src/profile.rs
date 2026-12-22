use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

macro_rules! named_variants {
    ($type:ident: $($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum $type {
            $($variant),+
        }

        impl $type {
            const ALL: &'static [Self] = &[$(Self::$variant),+];

            const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name),+
                }
            }
        }
    };
}

named_variants! {
    Probe:
    Analysis => "analysis",
    ProcessNeed => "process_need",
    ResolveLexicalName => "resolve_lexical_name",
    ParsedSource => "parsed_source",
    BindingImage => "binding_image",
    OakParseContext => "oak_parse_context",
    NamespaceImports => "namespace_imports",
    WorkerRequest => "worker_request",
    PackageFingerprint => "package_fingerprint",
    Finalize => "finalize",
    StoreBindingImage => "binding_image.store",
    ObjectsMerge => "binding_image.objects_merge",
    ImageExtend => "binding_image.image_extend",
    ProcessReferences => "process_references",
    ProcessCalls => "process_calls",
    GuardVerdict => "guard_verdict",
    ProcessEffects => "process_effects",
    LockWait => "lock_wait",
    FinalizeNamespaces => "finalize.namespaces",
    FinalizeExports => "finalize.exports",
    FinalizeRelocations => "finalize.relocations",
    FinalizeDiagnostics => "finalize.diagnostics",
    ExplanationBuild => "explain.build",
    ExplanationSerialize => "explain.serialize",
    ParseSyntax => "parse.syntax",
    ParseIndex => "parse.semantic_index",
    ParseDeclarations => "parse.declarations",
    ParseRegions => "parse.regions",
    ParseReferences => "parse.references",
    ParseCalls => "parse.calls",
    ParseGuards => "parse.guards",
    ParseEffects => "parse.effects",
}

named_variants! {
    Counter:
    ParseMemoHits => "parse_memo_hits",
    ParseMemoMisses => "parse_memo_misses",
    BindingLoadProcess => "binding_load_process_binding",
    NeedsStarted => "needs_started",
    QueueDepthMax => "queue_depth_max",
    TaskSteals => "task_steals",
    WorkerBusyMicros => "worker_busy_micros",
    RWorkerStartups => "r_worker_startups",
    RRequests => "r_requests",
    RRequestBytes => "r_request_bytes",
    RResponseBytes => "r_response_bytes",
    RBatchItems => "r_batch_items",
    FingerprintOperations => "fingerprint_operations",
    FingerprintFiles => "fingerprint_files",
    FingerprintBytes => "fingerprint_bytes",
}

const PROBE_COUNT: usize = Probe::ALL.len();
const COUNTER_COUNT: usize = Counter::ALL.len();

#[derive(Default)]
struct Cell {
    calls: AtomicU64,
    inclusive_nanos: AtomicU64,
    exclusive_nanos: AtomicU64,
    exclusive_allocations: AtomicU64,
    exclusive_bytes: AtomicU64,
}

type LockSites = HashMap<(&'static str, u32), (u64, u64)>;

struct Registry {
    probes: Vec<Cell>,
    counters: Vec<AtomicU64>,
    opcodes: Mutex<BTreeMap<String, (u64, u64)>>,
    lock_sites: Mutex<LockSites>,
    started: Instant,
}

fn registry() -> Option<&'static Registry> {
    if !cfg!(feature = "profile") {
        return None;
    }
    static REGISTRY: OnceLock<Option<Registry>> = OnceLock::new();
    REGISTRY
        .get_or_init(|| {
            std::env::var_os("SLINKER_PROFILE")
                .filter(|value| !value.is_empty() && value != "0")
                .map(|_| Registry {
                    probes: std::iter::repeat_with(Cell::default)
                        .take(PROBE_COUNT)
                        .collect(),
                    counters: std::iter::repeat_with(AtomicU64::default)
                        .take(COUNTER_COUNT)
                        .collect(),
                    opcodes: Mutex::default(),
                    lock_sites: Mutex::default(),
                    started: Instant::now(),
                })
        })
        .as_ref()
}

#[must_use]
pub fn enabled() -> bool {
    registry().is_some()
}

#[derive(Default)]
struct Frame {
    child_nanos: u64,
    child_allocations: u64,
    child_bytes: u64,
}

thread_local! {
    static STACK: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    static ACTIVE: RefCell<[u32; PROBE_COUNT]> = const { RefCell::new([0; PROBE_COUNT]) };
}

pub struct Span {
    live: Option<(Probe, Instant, u64, u64)>,
}

pub fn scoped<T>(probe: Probe, work: impl FnOnce() -> T) -> T {
    let _span = span(probe);
    work()
}

#[must_use]
pub fn span(probe: Probe) -> Span {
    let Some(registry) = registry() else {
        return Span { live: None };
    };
    registry.probes[probe as usize]
        .calls
        .fetch_add(1, Ordering::Relaxed);
    STACK.with(|stack| {
        stack.borrow_mut().push(Frame::default());
    });
    ACTIVE.with(|active| active.borrow_mut()[probe as usize] += 1);
    Span {
        live: Some((
            probe,
            Instant::now(),
            heap::thread_allocations(),
            heap::thread_bytes(),
        )),
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some((probe, start, allocations_before, bytes_before)) = self.live.take() else {
            return;
        };
        let Some(registry) = registry() else {
            return;
        };
        let elapsed = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let allocations = heap::thread_allocations().saturating_sub(allocations_before);
        let bytes = heap::thread_bytes().saturating_sub(bytes_before);
        let children = STACK.with(|stack| {
            let mut stack = stack.borrow_mut();
            let frame = stack.pop().unwrap_or_default();
            if let Some(parent) = stack.last_mut() {
                parent.child_nanos += elapsed;
                parent.child_allocations += allocations;
                parent.child_bytes += bytes;
            }
            frame
        });
        let outermost = ACTIVE.with(|active| {
            let mut active = active.borrow_mut();
            active[probe as usize] -= 1;
            active[probe as usize] == 0
        });
        let cell = &registry.probes[probe as usize];
        if outermost {
            cell.inclusive_nanos.fetch_add(elapsed, Ordering::Relaxed);
        }
        cell.exclusive_nanos.fetch_add(
            elapsed.saturating_sub(children.child_nanos),
            Ordering::Relaxed,
        );
        cell.exclusive_allocations.fetch_add(
            allocations.saturating_sub(children.child_allocations),
            Ordering::Relaxed,
        );
        cell.exclusive_bytes.fetch_add(
            bytes.saturating_sub(children.child_bytes),
            Ordering::Relaxed,
        );
    }
}

pub fn count(counter: Counter) {
    add(counter, 1);
}

pub fn lock_wait(site: &'static std::panic::Location<'static>, waited: std::time::Duration) {
    if let Some(registry) = registry() {
        let mut sites = registry.lock_sites.lock().expect("profile lock sites");
        let entry = sites.entry((site.file(), site.line())).or_default();
        entry.0 += 1;
        entry.1 += u64::try_from(waited.as_nanos()).unwrap_or(u64::MAX);
    }
}

fn lock_wait_report(registry: &Registry) -> String {
    let sites = registry.lock_sites.lock().expect("profile lock sites");
    let mut sites = sites.iter().collect::<Vec<_>>();
    sites.sort_by_key(|(_, (_, nanos))| std::cmp::Reverse(*nanos));
    let mut out = String::from("contended lock waits by call site\n");
    for ((file, line), (count, nanos)) in sites.into_iter().take(12) {
        let _ = writeln!(
            out,
            "  {file}:{line:<5} {count:>8} waits {:>10.1} ms",
            millis(*nanos)
        );
    }
    out
}

pub fn add(counter: Counter, amount: u64) {
    if let Some(registry) = registry() {
        registry.counters[counter as usize].fetch_add(amount, Ordering::Relaxed);
    }
}

pub fn max(counter: Counter, value: u64) {
    if let Some(registry) = registry() {
        registry.counters[counter as usize].fetch_max(value, Ordering::Relaxed);
    }
}

pub fn r_request(opcode: &str, request_bytes: usize, response_bytes: usize, nanos: u64) {
    if let Some(registry) = registry() {
        add(Counter::RRequests, 1);
        add(Counter::RRequestBytes, request_bytes as u64);
        add(Counter::RResponseBytes, response_bytes as u64);
        let mut opcodes = registry.opcodes.lock().expect("profile opcodes");
        let entry = opcodes.entry(opcode.to_owned()).or_default();
        entry.0 += 1;
        entry.1 += nanos;
    }
}

fn millis(nanos: u64) -> f64 {
    nanos as f64 / 1_000_000.0
}

#[must_use]
pub fn report() -> Option<String> {
    let registry = registry()?;
    let mut out = String::new();
    #[cfg(feature = "profile")]
    out.push_str(&heap::summary());
    let wall = registry.started.elapsed();
    let _ = writeln!(
        out,
        "slinker profile (wall {:.0} ms)",
        wall.as_secs_f64() * 1e3
    );
    let _ = writeln!(
        out,
        "{:<30} {:>10} {:>12} {:>12} {:>12} {:>12}",
        "probe", "calls", "incl ms", "excl ms", "excl allocs", "excl MiB"
    );
    for probe in Probe::ALL {
        let cell = &registry.probes[*probe as usize];
        let calls = cell.calls.load(Ordering::Relaxed);
        if calls == 0 {
            continue;
        }
        let _ = writeln!(
            out,
            "{:<30} {:>10} {:>12.1} {:>12.1} {:>12} {:>12.1}",
            probe.name(),
            calls,
            millis(cell.inclusive_nanos.load(Ordering::Relaxed)),
            millis(cell.exclusive_nanos.load(Ordering::Relaxed)),
            cell.exclusive_allocations.load(Ordering::Relaxed),
            cell.exclusive_bytes.load(Ordering::Relaxed) as f64 / 1_048_576.0,
        );
    }
    out.push_str(&lock_wait_report(registry));
    let _ = writeln!(out, "counters");
    for counter in Counter::ALL {
        let value = registry.counters[*counter as usize].load(Ordering::Relaxed);
        if value != 0 {
            let _ = writeln!(out, "  {:<30} {value}", counter.name());
        }
    }
    let opcodes = registry.opcodes.lock().expect("profile opcodes");
    if !opcodes.is_empty() {
        let _ = writeln!(out, "r requests by opcode");
        for (opcode, (count, nanos)) in opcodes.iter() {
            let _ = writeln!(out, "  {opcode:<30} {count:>8} {:>10.1} ms", millis(*nanos));
        }
    }
    Some(out)
}

#[cfg(not(feature = "profile"))]
pub mod heap {
    pub fn thread_allocations() -> u64 {
        0
    }

    pub fn thread_bytes() -> u64 {
        0
    }
}

#[cfg(feature = "profile")]
pub mod heap {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);
    static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

    thread_local! {
        static THREAD_ALLOCATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        static THREAD_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    pub fn thread_bytes() -> u64 {
        THREAD_BYTES.with(std::cell::Cell::get)
    }

    pub fn thread_allocations() -> u64 {
        THREAD_ALLOCATIONS.with(std::cell::Cell::get)
    }

    pub struct CountingAllocator;

    fn grew(by: usize) {
        let live = LIVE.fetch_add(by, Ordering::Relaxed) + by;
        PEAK.fetch_max(live, Ordering::Relaxed);
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        let _ = THREAD_ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
        let _ = THREAD_BYTES.try_with(|total| total.set(total.get() + by as u64));
    }

    // SAFETY: every method forwards to `System` with the caller's layout and only adds relaxed counters.
    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            grew(layout.size());
            unsafe { System.alloc(layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            grew(layout.size());
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
            unsafe { System.dealloc(pointer, layout) }
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
            grew(new_size);
            unsafe { System.realloc(pointer, layout, new_size) }
        }
    }

    static BASELINE: AtomicUsize = AtomicUsize::new(0);

    #[derive(Clone, Copy, Debug)]
    pub struct Usage {
        pub peak_mib: f64,
        pub allocations: u64,
    }

    pub fn begin_measurement() {
        let live = LIVE.load(Ordering::Relaxed);
        BASELINE.store(live, Ordering::Relaxed);
        PEAK.store(live, Ordering::Relaxed);
        ALLOCATIONS.store(0, Ordering::Relaxed);
    }

    pub fn usage() -> Usage {
        let peak = PEAK.load(Ordering::Relaxed);
        let baseline = BASELINE.load(Ordering::Relaxed);
        Usage {
            peak_mib: peak.saturating_sub(baseline) as f64 / 1_048_576.0,
            allocations: ALLOCATIONS.load(Ordering::Relaxed),
        }
    }

    pub fn summary() -> String {
        format!(
            "heap: peak {:.1} MiB, live {:.1} MiB, {} allocations\n",
            PEAK.load(Ordering::Relaxed) as f64 / 1_048_576.0,
            LIVE.load(Ordering::Relaxed) as f64 / 1_048_576.0,
            ALLOCATIONS.load(Ordering::Relaxed)
        )
    }
}
