//! Standalone read-only benchmark comparing Doudive's current DFS Accessibility
//! capture (`AxEngine::capture_frontmost_with_hint`) against WebKit/Chromium's
//! `AXUIElementsForSearchPredicate` parameterized attribute on real browser
//! windows.
//!
//! Zero modifications to production AX code.
//!
//! Usage:
//!   cargo run --release -p doudive-macos-sys --example ax_web_bench -- \
//!     [--pid <PID>] [--app "Google Chrome"] [--runs 5] [--limit 300] [--delay 0]

use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::process::Command;
use std::time::{Duration, Instant};

use doudive_macos_sys::ffi::*;
use doudive_macos_sys::AxEngine;

extern "C" {
    static kCFBooleanFalse: CFBooleanRef;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;

    fn CFDictionaryCreate(
        allocator: CFAllocatorRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        num_values: CFIndex,
        key_callbacks: *const u8,
        value_callbacks: *const u8,
    ) -> CFDictionaryRef;

    fn AXUIElementCopyParameterizedAttributeValue(
        element: AXUIElementRef,
        parameterized_attribute: CFStringRef,
        parameter: CFTypeRef,
        result: *mut CFTypeRef,
    ) -> AXError;
}

struct OwnedAx(AXUIElementRef);

impl Drop for OwnedAx {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0 as CFTypeRef) };
        }
    }
}

struct BenchArgs {
    pid: Option<i32>,
    app: Option<String>,
    runs: usize,
    limit: i64,
    delay_secs: u64,
}

fn parse_args() -> BenchArgs {
    let mut args = std::env::args().skip(1);
    let mut out = BenchArgs {
        pid: None,
        app: None,
        runs: 5,
        limit: 300,
        delay_secs: 0,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pid" => {
                out.pid = args.next().and_then(|v| v.parse().ok());
            }
            "--app" => {
                out.app = args.next();
            }
            "--runs" => {
                if let Some(v) = args.next().and_then(|v| v.parse().ok()) {
                    out.runs = v;
                }
            }
            "--limit" => {
                if let Some(v) = args.next().and_then(|v| v.parse().ok()) {
                    out.limit = v;
                }
            }
            "--delay" => {
                if let Some(v) = args.next().and_then(|v| v.parse().ok()) {
                    out.delay_secs = v;
                }
            }
            _ => {}
        }
    }
    out
}

fn pgrep_pid(name: &str) -> Option<i32> {
    let out = Command::new("pgrep").args(["-x", name]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .and_then(|line| line.trim().parse::<i32>().ok())
}

fn resolve_target_pid(args: &BenchArgs) -> Option<(i32, String)> {
    if let Some(pid) = args.pid {
        return Some((pid, format!("pid:{pid}")));
    }
    if let Some(app) = &args.app {
        if let Some(pid) = pgrep_pid(app) {
            return Some((pid, app.clone()));
        }
    }
    for browser in [
        "Google Chrome",
        "Safari",
        "Arc",
        "Microsoft Edge",
        "Brave Browser",
    ] {
        if let Some(pid) = pgrep_pid(browser) {
            return Some((pid, browser.to_owned()));
        }
    }
    unsafe {
        let sys = AXUIElementCreateSystemWide();
        let attr = cfstring_new("AXFocusedApplication");
        let mut val: CFTypeRef = std::ptr::null();
        let err = AXUIElementCopyAttributeValue(sys, attr, &mut val);
        CFRelease(attr as CFTypeRef);
        CFRelease(sys as CFTypeRef);
        if err == kAXErrorSuccess && !val.is_null() {
            let mut pid: i32 = 0;
            AXUIElementGetPid(val as AXUIElementRef, &mut pid);
            CFRelease(val);
            if pid > 0 {
                return Some((pid, format!("focused:{pid}")));
            }
        }
    }
    None
}

unsafe fn copy_attr(el: AXUIElementRef, name: &str) -> Option<CFTypeRef> {
    let key = cfstring_new(name);
    let mut val: CFTypeRef = std::ptr::null();
    let err = AXUIElementCopyAttributeValue(el, key, &mut val);
    CFRelease(key as CFTypeRef);
    if err == kAXErrorSuccess && !val.is_null() {
        Some(val)
    } else {
        None
    }
}

unsafe fn copy_str(el: AXUIElementRef, name: &str) -> Option<String> {
    let val = copy_attr(el, name)?;
    let out = cfstring_to_rust(val);
    CFRelease(val);
    out
}

unsafe fn find_web_areas(root: AXUIElementRef, max_nodes: usize) -> Vec<OwnedAx> {
    let mut queue = VecDeque::new();
    let mut found = Vec::new();
    CFRetain(root as CFTypeRef);
    queue.push_back(OwnedAx(root));
    let mut visited = 0usize;
    while let Some(node) = queue.pop_front() {
        visited += 1;
        if visited > max_nodes {
            break;
        }
        let is_web = copy_str(node.0, "AXRole").as_deref() == Some("AXWebArea");
        if is_web {
            CFRetain(node.0 as CFTypeRef);
            found.push(OwnedAx(node.0));
        }
        if let Some(kids) = copy_attr(node.0, "AXChildren") {
            if CFGetTypeID(kids) == CFArrayGetTypeID() {
                let n = CFArrayGetCount(kids as CFArrayRef).min(64);
                for i in 0..n {
                    let child = CFArrayGetValueAtIndex(kids as CFArrayRef, i);
                    if !child.is_null() && CFGetTypeID(child) == AXUIElementGetTypeID() {
                        CFRetain(child);
                        queue.push_back(OwnedAx(child as AXUIElementRef));
                    }
                }
            }
            CFRelease(kids);
        }
    }
    found
}

unsafe fn search_predicate(
    web_area: AXUIElementRef,
    search_key: &str,
    visible_only: bool,
    limit: i64,
) -> Result<Vec<OwnedAx>, AXError> {
    let k_search_key = cfstring_new("AXSearchKey");
    let k_direction = cfstring_new("AXDirection");
    let k_limit = cfstring_new("AXResultsLimit");
    let k_immediate = cfstring_new("AXImmediateDescendantsOnly");
    let k_visible = cfstring_new("AXVisibleOnly");

    let v_search_key = cfstring_new(search_key);
    let v_direction = cfstring_new("AXDirectionNext");
    let v_limit = CFNumberCreate(
        std::ptr::null(),
        kCFNumberSInt64Type,
        (&limit as *const i64).cast::<c_void>(),
    );
    let v_immediate = kCFBooleanFalse as CFTypeRef;
    let v_visible = if visible_only {
        kCFBooleanTrue as CFTypeRef
    } else {
        kCFBooleanFalse as CFTypeRef
    };

    let keys = [
        k_search_key as CFTypeRef,
        k_direction as CFTypeRef,
        k_limit as CFTypeRef,
        k_immediate as CFTypeRef,
        k_visible as CFTypeRef,
    ];
    let vals = [
        v_search_key as CFTypeRef,
        v_direction as CFTypeRef,
        v_limit,
        v_immediate,
        v_visible,
    ];

    let dict = CFDictionaryCreate(
        std::ptr::null(),
        keys.as_ptr(),
        vals.as_ptr(),
        keys.len() as CFIndex,
        &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks,
    );

    let attr = cfstring_new("AXUIElementsForSearchPredicate");
    let mut out: CFTypeRef = std::ptr::null();
    let err =
        AXUIElementCopyParameterizedAttributeValue(web_area, attr, dict as CFTypeRef, &mut out);

    CFRelease(attr as CFTypeRef);
    CFRelease(dict as CFTypeRef);
    for cf in [
        k_search_key as CFTypeRef,
        k_direction as CFTypeRef,
        k_limit as CFTypeRef,
        k_immediate as CFTypeRef,
        k_visible as CFTypeRef,
        v_search_key as CFTypeRef,
        v_direction as CFTypeRef,
        v_limit,
    ] {
        CFRelease(cf);
    }

    if err != kAXErrorSuccess {
        if !out.is_null() {
            CFRelease(out);
        }
        return Err(err);
    }

    let mut handles = Vec::new();
    if !out.is_null() {
        if CFGetTypeID(out) == CFArrayGetTypeID() {
            let n = CFArrayGetCount(out as CFArrayRef);
            handles.reserve(n as usize);
            for i in 0..n {
                let item = CFArrayGetValueAtIndex(out as CFArrayRef, i);
                if !item.is_null() && CFGetTypeID(item) == AXUIElementGetTypeID() {
                    CFRetain(item);
                    handles.push(OwnedAx(item as AXUIElementRef));
                }
            }
        }
        CFRelease(out);
    }
    Ok(handles)
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct ElemSig {
    role: String,
    title: String,
    cx_bin: i32,
    cy_bin: i32,
}

unsafe fn hydrate_batch(handles: &[OwnedAx]) -> (usize, HashSet<ElemSig>) {
    let names = [
        cfstring_new("AXRole"),
        cfstring_new("AXTitle"),
        cfstring_new("AXDescription"),
        cfstring_new("AXValue"),
        cfstring_new("AXPosition"),
        cfstring_new("AXSize"),
        cfstring_new("AXEnabled"),
    ];
    let raw_names: [CFTypeRef; 7] = [
        names[0] as CFTypeRef,
        names[1] as CFTypeRef,
        names[2] as CFTypeRef,
        names[3] as CFTypeRef,
        names[4] as CFTypeRef,
        names[5] as CFTypeRef,
        names[6] as CFTypeRef,
    ];
    let attr_array = CFArrayCreate(
        std::ptr::null(),
        raw_names.as_ptr(),
        raw_names.len() as CFIndex,
        &kCFTypeArrayCallBacks,
    );

    let mut sigs = HashSet::new();
    let mut valid_with_frame = 0usize;

    for h in handles {
        let mut values: CFArrayRef = std::ptr::null();
        let err = AXUIElementCopyMultipleAttributeValues(h.0, attr_array, 0, &mut values);
        if err != kAXErrorSuccess || values.is_null() {
            continue;
        }
        let count = CFArrayGetCount(values);
        if count == 7 {
            let role = cfstring_to_rust(CFArrayGetValueAtIndex(values, 0)).unwrap_or_default();
            let title = cfstring_to_rust(CFArrayGetValueAtIndex(values, 1))
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    cfstring_to_rust(CFArrayGetValueAtIndex(values, 2)).filter(|s| !s.is_empty())
                })
                .or_else(|| {
                    cfstring_to_rust(CFArrayGetValueAtIndex(values, 3)).filter(|s| !s.is_empty())
                })
                .unwrap_or_default();

            let pos_ref = CFArrayGetValueAtIndex(values, 4);
            let size_ref = CFArrayGetValueAtIndex(values, 5);
            let mut pt = CGPoint::default();
            let mut sz = CGSize::default();
            let has_pos = !pos_ref.is_null()
                && CFGetTypeID(pos_ref) == AXValueGetTypeID()
                && AXValueGetValue(
                    pos_ref as AXValueRef,
                    kAXValueCGPointType,
                    (&mut pt as *mut CGPoint).cast::<c_void>(),
                );
            let has_sz = !size_ref.is_null()
                && CFGetTypeID(size_ref) == AXValueGetTypeID()
                && AXValueGetValue(
                    size_ref as AXValueRef,
                    kAXValueCGSizeType,
                    (&mut sz as *mut CGSize).cast::<c_void>(),
                );
            if has_pos && has_sz && sz.width > 1.0 && sz.height > 1.0 {
                valid_with_frame += 1;
                let cx = ((pt.x + sz.width * 0.5) / 16.0).round() as i32;
                let cy = ((pt.y + sz.height * 0.5) / 16.0).round() as i32;
                sigs.insert(ElemSig {
                    role,
                    title: title.chars().take(24).collect(),
                    cx_bin: cx,
                    cy_bin: cy,
                });
            }
        }
        CFRelease(values as CFTypeRef);
    }

    CFRelease(attr_array as CFTypeRef);
    for n in names {
        CFRelease(n as CFTypeRef);
    }
    (valid_with_frame, sigs)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn main() {
    let args = parse_args();
    if args.delay_secs > 0 {
        eprintln!(
            "Waiting {}s (switch to your target browser window now)...",
            args.delay_secs
        );
        std::thread::sleep(Duration::from_secs(args.delay_secs));
    }

    let trusted = unsafe { AXIsProcessTrusted() };
    println!("AXIsProcessTrusted = {trusted}");
    if !trusted {
        eprintln!(
            "Accessibility permission is NOT granted to this terminal process.\n\
             Grant permission in System Settings -> Privacy & Security -> Accessibility \
             (or run inside an authorized terminal) to measure real browser AX trees."
        );
        std::process::exit(2);
    }

    let Some((pid, label)) = resolve_target_pid(&args) else {
        eprintln!("Could not find a target browser or focused app PID. Pass --pid <PID>.");
        std::process::exit(1);
    };
    println!(
        "Target: {label} (pid={pid}) | runs={} | predicate limit={}",
        args.runs, args.limit
    );

    let geom = doudive_macos_sys::main_display_geometry();
    let ax = AxEngine::new();
    // Warm up once so Chrome/Electron AXManualAccessibility wake-up doesn't skew run 1.
    let warmup = ax.capture_frontmost_with_hint(Some(pid), None, geom, 240);
    println!(
        "Warmup DFS: app='{}' elements={} incomplete={} elapsed={:.1}ms",
        warmup.app_name,
        warmup.elements.len(),
        warmup.incomplete,
        warmup.elapsed_ms
    );

    let web_area = unsafe {
        let app_el = AXUIElementCreateApplication(pid);
        AXUIElementSetMessagingTimeout(app_el, 0.25);
        let root = copy_attr(app_el, "AXFocusedWindow")
            .or_else(|| copy_attr(app_el, "AXMainWindow"))
            .or_else(|| {
                let wins = copy_attr(app_el, "AXWindows")?;
                let first = if CFGetTypeID(wins) == CFArrayGetTypeID()
                    && CFArrayGetCount(wins as CFArrayRef) > 0
                {
                    let w = CFArrayGetValueAtIndex(wins as CFArrayRef, 0);
                    if !w.is_null() && CFGetTypeID(w) == AXUIElementGetTypeID() {
                        CFRetain(w);
                        Some(w)
                    } else {
                        None
                    }
                } else {
                    None
                };
                CFRelease(wins);
                first
            })
            .map(|r| OwnedAx(r as AXUIElementRef));
        CFRelease(app_el as CFTypeRef);
        let Some(root) = root else {
            eprintln!("Target app pid={pid} has no accessible focused/main window.");
            std::process::exit(1);
        };
        let win_title = copy_str(root.0, "AXTitle").unwrap_or_default();
        println!("Window title: '{win_title}'");
        find_web_areas(root.0, 1200)
    };

    println!("Found {} AXWebArea(s) in target window", web_area.len());
    let web_area = web_area.into_iter().max_by_key(|wa| unsafe {
        search_predicate(wa.0, "AXAnyTypeSearchKey", true, args.limit)
            .map(|v| v.len())
            .unwrap_or(0)
    });
    let Some(web_area) = web_area else {
        eprintln!("No AXWebArea found in target window (is a web page open?).");
        std::process::exit(1);
    };
    unsafe {
        let url = copy_attr(web_area.0, "AXURL")
            .and_then(|u| {
                let s = if CFGetTypeID(u) == CFURLGetTypeID() {
                    cfstring_to_rust(CFURLGetString(u))
                } else {
                    cfstring_to_rust(u)
                };
                CFRelease(u);
                s
            })
            .unwrap_or_else(|| "<unavailable>".into());
        println!("AXWebArea URL: {url}");
    }

    let mut dfs_ms = Vec::with_capacity(args.runs);
    let mut dfs_counts = Vec::with_capacity(args.runs);
    let mut dfs_last_sigs: HashSet<ElemSig> = HashSet::new();
    let mut dfs_incomplete = 0usize;

    let search_modes = [
        ("AXAnyTypeSearchKey (visible)", "AXAnyTypeSearchKey", true),
        ("AXAnyTypeSearchKey (all)", "AXAnyTypeSearchKey", false),
        ("AXControlSearchKey (visible)", "AXControlSearchKey", true),
        ("AXLinkSearchKey (visible)", "AXLinkSearchKey", true),
    ];

    struct ModeStats {
        ipc_ms: Vec<f64>,
        hydrate_ms: Vec<f64>,
        total_ms: Vec<f64>,
        handles: usize,
        framed: usize,
        errors: Vec<AXError>,
        last_sigs: HashSet<ElemSig>,
    }
    let mut stats: Vec<ModeStats> = search_modes
        .iter()
        .map(|_| ModeStats {
            ipc_ms: Vec::with_capacity(args.runs),
            hydrate_ms: Vec::with_capacity(args.runs),
            total_ms: Vec::with_capacity(args.runs),
            handles: 0,
            framed: 0,
            errors: Vec::new(),
            last_sigs: HashSet::new(),
        })
        .collect();

    for run in 0..args.runs {
        // Path A: Doudive current DFS
        let t0 = Instant::now();
        let snap = ax.capture_frontmost_with_hint(Some(pid), None, geom, 240);
        let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
        dfs_ms.push(elapsed);
        dfs_counts.push(snap.elements.len());
        if snap.incomplete {
            dfs_incomplete += 1;
        }
        if run + 1 == args.runs {
            dfs_last_sigs = snap
                .elements
                .iter()
                .map(|e| {
                    let (lx, ly) = geom.norm_to_logical(e.cx as f64, e.cy as f64);
                    ElemSig {
                        role: e.role.clone(),
                        title: e.title.chars().take(24).collect(),
                        cx_bin: (lx / 16.0).round() as i32,
                        cy_bin: (ly / 16.0).round() as i32,
                    }
                })
                .collect();
        }

        // Path B: AXUIElementsForSearchPredicate modes
        for (idx, (_, key, vis)) in search_modes.iter().enumerate() {
            let t_ipc = Instant::now();
            let res = unsafe { search_predicate(web_area.0, key, *vis, args.limit) };
            let ipc = t_ipc.elapsed().as_secs_f64() * 1000.0;
            match res {
                Ok(handles) => {
                    let t_hyd = Instant::now();
                    let (framed, sigs) = unsafe { hydrate_batch(&handles) };
                    let hyd = t_hyd.elapsed().as_secs_f64() * 1000.0;
                    stats[idx].ipc_ms.push(ipc);
                    stats[idx].hydrate_ms.push(hyd);
                    stats[idx].total_ms.push(ipc + hyd);
                    stats[idx].handles = handles.len();
                    stats[idx].framed = framed;
                    if run + 1 == args.runs {
                        stats[idx].last_sigs = sigs;
                    }
                }
                Err(code) => {
                    stats[idx].errors.push(code);
                }
            }
        }
    }

    dfs_ms.sort_by(|a, b| a.total_cmp(b));
    println!("\n=== Benchmark Summary ({} runs) ===", args.runs);
    println!(
        "[A] Doudive DFS: p50={:.1}ms p95={:.1}ms min={:.1}ms max={:.1}ms | elements={} | incomplete={}/{}",
        percentile(&dfs_ms, 0.5),
        percentile(&dfs_ms, 0.95),
        dfs_ms.first().copied().unwrap_or(0.0),
        dfs_ms.last().copied().unwrap_or(0.0),
        dfs_counts.last().copied().unwrap_or(0),
        dfs_incomplete,
        args.runs,
    );

    let mut combined_ctrl_link: HashSet<ElemSig> = HashSet::new();
    for (idx, (name, _, _)) in search_modes.iter().enumerate() {
        let st = &mut stats[idx];
        if !st.errors.is_empty() && st.total_ms.is_empty() {
            println!("[B] {name}: UNSUPPORTED/ERROR codes={:?}", st.errors);
            continue;
        }
        st.ipc_ms.sort_by(|a, b| a.total_cmp(b));
        st.hydrate_ms.sort_by(|a, b| a.total_cmp(b));
        st.total_ms.sort_by(|a, b| a.total_cmp(b));
        let overlap = dfs_last_sigs.intersection(&st.last_sigs).count();
        let coverage = if dfs_last_sigs.is_empty() {
            0.0
        } else {
            overlap as f64 / dfs_last_sigs.len() as f64 * 100.0
        };
        println!(
            "[B] {name}: total p50={:.1}ms p95={:.1}ms (ipc={:.1}ms + hydrate={:.1}ms) | handles={} framed={} | overlap_with_DFS={}/{} ({:.1}%)",
            percentile(&st.total_ms, 0.5),
            percentile(&st.total_ms, 0.95),
            percentile(&st.ipc_ms, 0.5),
            percentile(&st.hydrate_ms, 0.5),
            st.handles,
            st.framed,
            overlap,
            dfs_last_sigs.len(),
            coverage,
        );
        if idx == 2 || idx == 3 {
            combined_ctrl_link.extend(st.last_sigs.iter().cloned());
        }
    }
    if !combined_ctrl_link.is_empty() && !dfs_last_sigs.is_empty() {
        let overlap = dfs_last_sigs.intersection(&combined_ctrl_link).count();
        println!(
            "[B] Combined Controls+Links union: unique={} | overlap_with_DFS={}/{} ({:.1}%)",
            combined_ctrl_link.len(),
            overlap,
            dfs_last_sigs.len(),
            overlap as f64 / dfs_last_sigs.len() as f64 * 100.0,
        );
        let mut only_dfs_roles: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for s in dfs_last_sigs.difference(&combined_ctrl_link) {
            *only_dfs_roles.entry(s.role.clone()).or_insert(0) += 1;
        }
        println!("    Only in DFS (not in Controls+Links): {only_dfs_roles:?}");
        let mut only_pred_roles: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for s in combined_ctrl_link.difference(&dfs_last_sigs) {
            *only_pred_roles.entry(s.role.clone()).or_insert(0) += 1;
        }
        println!("    Only in Controls+Links (missed by DFS): {only_pred_roles:?}");
    }
    if let Some(any_vis) = stats.first() {
        if !any_vis.last_sigs.is_empty() && !dfs_last_sigs.is_empty() {
            let mut only_dfs_roles: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            for s in dfs_last_sigs.difference(&any_vis.last_sigs) {
                *only_dfs_roles.entry(s.role.clone()).or_insert(0) += 1;
            }
            println!("    Only in DFS (not in AnyType visible): {only_dfs_roles:?}");
        }
    }
}
