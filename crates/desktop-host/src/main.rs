// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn main() {
    match real_main() {
        Ok(0) => {}
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("desktop-host: {err}");
            std::process::exit(2);
        }
    }
}

#[cfg(not(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
)))]
fn main() {
    eprintln!("desktop-host: only supported on x86_64 or aarch64 Linux or arm64 macOS");
    std::process::exit(2);
}

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[cfg_attr(not(feature = "native-replay"), allow(dead_code))]
mod linux {
    use std::collections::{HashMap, HashSet};
    #[cfg(feature = "native-replay")]
    use std::ffi::CString;
    use std::fs;
    #[cfg(feature = "native-replay")]
    use std::os::unix::ffi::OsStrExt;
    #[cfg(feature = "native-replay")]
    use std::os::unix::process::ExitStatusExt;
    use std::path::{Path, PathBuf};

    use conformance::{
        JudgeOptions, KnownEntries, Scenarios, WarningSink, is_device_baseline_path, judge_report,
        load_known,
    };
    use serde_json::{Value, json};

    const DEFAULT_FILTER: &str = "hal.probe,hal.adaptive,mem.alias";
    const DEFAULT_OUT: &str = "crates/target/desktop-run/report.json";

    #[cfg(feature = "native-replay")]
    unsafe extern "C" {
        fn nxhost_conformance_run(
            filter: *const std::ffi::c_char,
            out_json_path: *const std::ffi::c_char,
            force_shadow: std::ffi::c_int,
            force_bcn_fallback: std::ffi::c_int,
            force_no_null_desc: std::ffi::c_int,
        ) -> std::ffi::c_int;
    }

    struct Args {
        filter: String,
        out: PathBuf,
        force_shadow: bool,
        force_bcn_fallback: bool,
        force_no_null_desc: bool,
        direct: bool,
    }

    fn usage() -> &'static str {
        "usage: desktop-host [--filter id[,id...]] [--out report.json] [--force-shadow] [--force-bcn-fallback] [--force-no-null-desc]"
    }

    fn parse_args() -> Result<Args, String> {
        let mut filter = DEFAULT_FILTER.to_string();
        let mut out = PathBuf::from(DEFAULT_OUT);
        let mut force_shadow = false;
        let mut force_bcn_fallback = false;
        let mut force_no_null_desc = false;
        let mut direct = false;
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "-h" | "--help" => return Err(usage().to_string()),
                "--filter" => {
                    filter = args
                        .next()
                        .ok_or_else(|| "--filter requires a value".to_string())?;
                }
                "--out" => {
                    out = PathBuf::from(
                        args.next()
                            .ok_or_else(|| "--out requires a value".to_string())?,
                    );
                }
                "--force-shadow" => force_shadow = true,
                "--force-bcn-fallback" => force_bcn_fallback = true,
                "--force-no-null-desc" => force_no_null_desc = true,
                "--direct" => direct = true,
                other => return Err(format!("unknown argument {other}\n{}", usage())),
            }
        }
        Ok(Args {
            filter,
            out,
            force_shadow,
            force_bcn_fallback,
            force_no_null_desc,
            direct,
        })
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Job {
        filter: String,
        env: Vec<(String, String)>,
    }

    fn expand_jobs(tokens: &[String], scenarios: &Scenarios) -> Vec<Job> {
        let mut jobs = Vec::new();
        for token in tokens {
            let matched: Vec<(&str, &conformance::Scenario)> = scenarios
                .iter()
                .filter(|(id, _)| id_matches(token, id))
                .collect();
            if matched.is_empty() || matched.iter().all(|(_, scenario)| scenario.env.is_empty()) {
                jobs.push(Job {
                    filter: token.clone(),
                    env: Vec::new(),
                });
                continue;
            }
            for (id, scenario) in matched {
                jobs.push(Job {
                    filter: id.to_string(),
                    env: scenario.env.clone(),
                });
            }
        }
        jobs
    }

    /// The registry env values a `--direct` process actually has: only keys whose process value equals the registry's.
    fn applied_env(
        env: &[(String, String)],
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Vec<(String, String)> {
        env.iter()
            .filter(|(key, value)| lookup(key).is_some_and(|actual| actual == *value))
            .cloned()
            .collect()
    }

    /// The job a `--direct` invocation runs: the registry env it was actually given, never env it was not given.
    fn direct_job(
        raw: &str,
        scenarios: &Scenarios,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Job {
        Job {
            filter: raw.to_string(),
            env: scenarios
                .get(raw)
                .map(|scenario| applied_env(&scenario.env, &lookup))
                .unwrap_or_default(),
        }
    }

    /// Whether a job runs in a child process with its env, rather than in this process.
    fn uses_child(args: &Args, job: &Job) -> bool {
        !args.direct && !job.env.is_empty()
    }

    fn annotate_env(report: &mut Value, job: &Job) {
        if job.env.is_empty() {
            return;
        }
        let env: serde_json::Map<String, Value> = job
            .env
            .iter()
            .map(|(key, value)| (key.clone(), Value::String(value.clone())))
            .collect();
        if let Some(rows) = report.get_mut("results").and_then(Value::as_array_mut) {
            for row in rows {
                if row.get("id").and_then(Value::as_str) == Some(job.filter.as_str()) {
                    if let Some(map) = row.as_object_mut() {
                        map.insert("env".to_string(), Value::Object(env.clone()));
                    }
                }
            }
        }
    }

    fn load_known_for_report(report: &Value) -> Result<KnownEntries, String> {
        let key = conformance::report_device_key(report).map_err(|err| err.to_string())?;
        load_known(&conformance::default_known_dir(), &key).map_err(|err| err.to_string())
    }

    fn child_command(job: &Job, out: &Path, args: &Args) -> Result<std::process::Command, String> {
        let exe = std::env::current_exe()
            .map_err(|e| format!("cannot find desktop-host executable: {e}"))?;
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--filter")
            .arg(&job.filter)
            .arg("--out")
            .arg(out)
            .arg("--direct");
        if args.force_shadow {
            cmd.arg("--force-shadow");
        }
        if args.force_bcn_fallback {
            cmd.arg("--force-bcn-fallback");
        }
        if args.force_no_null_desc {
            cmd.arg("--force-no-null-desc");
        }
        for (key, value) in &job.env {
            cmd.env(key, value);
        }
        Ok(cmd)
    }

    #[cfg(feature = "native-replay")]
    fn child_exit(filter: &str, status: std::process::ExitStatus) -> Result<i32, String> {
        if let Some(signal) = status.signal() {
            return Err(format!("scenario {filter} crashed (signal {signal})"));
        }
        Ok(status.code().unwrap_or(1))
    }

    #[cfg(feature = "native-replay")]
    fn run_child(job: &Job, out: &Path, args: &Args) -> Result<i32, String> {
        let mut cmd = child_command(job, out, args)?;
        let status = cmd
            .status()
            .map_err(|e| format!("cannot run scenario {}: {e}", job.filter))?;
        child_exit(&job.filter, status)
    }

    #[cfg(feature = "native-replay")]
    fn path_cstring(path: &Path) -> Result<CString, String> {
        CString::new(path.as_os_str().as_bytes())
            .map_err(|_| format!("path contains NUL: {}", path.display()))
    }

    fn ensure_parent(path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
        }
        Ok(())
    }

    fn write_report(path: &Path, report: &Value) -> Result<(), String> {
        ensure_parent(path)?;
        // Re-check after create_dir_all: creating a parent component can change
        // how the path resolves, and the write must still never land in a
        // device baseline.
        reject_device_baseline(path)?;
        let mut text = serde_json::to_string_pretty(report)
            .map_err(|e| format!("cannot format report: {e}"))?;
        text.push('\n');
        fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    fn report_string<'a>(report: &'a Value, object: &str, key: &str) -> &'a str {
        report
            .get(object)
            .and_then(|value| value.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    fn desktop_vulkan_impl(report: &Value) -> Result<&'static str, String> {
        let mut haystack = String::new();
        for (object, key) in [
            ("device", "gpu_renderer"),
            ("device", "driver_name"),
            ("driver_profile", "gpu_name"),
            ("driver_profile", "driver_name"),
            ("driver_profile", "driver_info"),
        ] {
            haystack.push_str(report_string(report, object, key));
            haystack.push(' ');
        }
        let lower = haystack.to_ascii_lowercase();
        if lower.contains("llvmpipe") {
            Ok("software:llvmpipe")
        } else if lower.contains("lavapipe") {
            Ok("software:lavapipe")
        } else if lower.contains("softpipe") {
            Ok("software:softpipe")
        } else if lower.contains("swiftshader") {
            Ok("software:swiftshader")
        } else if lower.contains("moltenvk") {
            // A real GPU behind a translation layer: still correctness-only (platform
            // "desktop"), but kept apart from the software drivers' reports.
            Ok("translation:moltenvk")
        } else {
            let name = haystack.trim();
            let name = if name.is_empty() {
                "unknown Vulkan device"
            } else {
                name
            };
            Err(format!(
                "the desktop lane requires a software Vulkan driver (llvmpipe/lavapipe) or MoltenVK; got {name}"
            ))
        }
    }

    // A desktop report is correctness-only evidence for the software Vulkan path.
    // Reuse the existing platform and vulkan_impl fields; no extra field is needed.
    fn tag_desktop_report(report: &mut Value) -> Result<(), String> {
        let vulkan_impl = desktop_vulkan_impl(report)?;
        let Some(object) = report.as_object_mut() else {
            return Err("report JSON is not an object".to_string());
        };
        object.insert("platform".to_string(), Value::String("desktop".to_string()));
        object.insert(
            "vulkan_impl".to_string(),
            Value::String(vulkan_impl.to_string()),
        );
        Ok(())
    }

    fn parse_filter(raw: &str) -> Result<Vec<String>, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("--filter is empty; pass a scenario id or prefix".to_string());
        }
        let tokens: Vec<String> = trimmed
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if tokens.is_empty() {
            return Err(format!(
                "--filter \"{trimmed}\" has no scenario ids; pass ids or prefixes separated by commas"
            ));
        }
        Ok(tokens)
    }

    #[cfg(feature = "native-replay")]
    fn run_one(
        filter: &str,
        out: &Path,
        force_shadow: bool,
        force_bcn_fallback: bool,
        force_no_null_desc: bool,
    ) -> Result<i32, String> {
        ensure_parent(out)?;
        let c_filter = CString::new(filter).map_err(|_| "filter contains NUL".to_string())?;
        let c_out = path_cstring(out)?;
        let rc = unsafe {
            nxhost_conformance_run(
                c_filter.as_ptr(),
                c_out.as_ptr(),
                force_shadow as std::ffi::c_int,
                force_bcn_fallback as std::ffi::c_int,
                force_no_null_desc as std::ffi::c_int,
            )
        };
        Ok(rc as i32)
    }

    fn read_report(path: &Path) -> Result<Value, String> {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("cannot read report {}: {e}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|e| format!("invalid report JSON {}: {e}", path.display()))
    }

    fn create_temp_dir() -> Result<PathBuf, String> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for attempt in 0..100u32 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = base.join(format!("peanuts-desktop-{pid}-{nanos:x}-{attempt}"));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
            }
        }
        Err("cannot create a temporary report directory".to_string())
    }

    #[cfg(feature = "native-replay")]
    fn report_rows(report: &Value) -> Vec<Value> {
        report
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    fn id_matches(token: &str, id: &str) -> bool {
        id == token || id.starts_with(token)
    }

    fn describe_bad_row(id: &str, status: &str, detail: &str) -> String {
        let what = if status == "SKIP" {
            "did not run"
        } else {
            "did not pass"
        };
        if detail.is_empty() {
            format!("scenario {id} {what} (status {status})")
        } else {
            format!("scenario {id} {what} (status {status}): {detail}")
        }
    }

    // Every requested scenario must have a PASS or PASS-FALLBACK row: a SKIP or FAIL
    // exits 1, and a filter that matches no scenario exits 2.
    fn validate_results(
        tokens: &[String],
        rows: &[Value],
        accepted: &dyn Fn(&Value) -> bool,
    ) -> Result<(), (i32, String)> {
        let mut missing = Vec::new();
        let mut bad = Vec::new();
        let mut check = |row: &Value| {
            if !accepted(row) {
                let id = row["id"].as_str().unwrap_or("?");
                let status = row["status"].as_str().unwrap_or("");
                let detail = row["detail"].as_str().unwrap_or("");
                bad.push(describe_bad_row(id, status, detail));
            }
        };
        if tokens.is_empty() {
            if rows.is_empty() {
                return Err((2, "report has no scenario results".to_string()));
            }
            rows.iter().for_each(check);
        } else {
            for token in tokens {
                let mut found = false;
                for row in rows {
                    if row["id"].as_str().is_some_and(|id| id_matches(token, id)) {
                        found = true;
                        check(row);
                    }
                }
                if !found {
                    missing.push(format!("filter '{token}' matched no scenario"));
                }
            }
        }
        if !missing.is_empty() {
            let mut msg = missing.join("\n  ");
            if !bad.is_empty() {
                msg.push_str("\n  ");
                msg.push_str(&bad.join("\n  "));
            }
            return Err((2, msg));
        }
        if !bad.is_empty() {
            return Err((1, bad.join("\n  ")));
        }
        Ok(())
    }

    fn report_ran_vka_scenario(report: &Value) -> bool {
        report
            .get("results")
            .and_then(Value::as_array)
            .is_some_and(|rows| {
                rows.iter().any(|row| {
                    row.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id != "hal.probe")
                })
            })
    }

    /// The verdicts the desktop lane accepts: PASS, FIXED and KNOWN (the same judging the host rows show).
    fn accepted_verdict(verdict: Option<&str>) -> bool {
        matches!(verdict, Some("KNOWN" | "FIXED" | "PASS"))
    }

    fn desktop_verdicts(
        report: &conformance::Report,
        scenarios: &Scenarios,
        known: &KnownEntries,
    ) -> HashMap<String, String> {
        let mut warnings = WarningSink::new();
        judge_report(
            report,
            scenarios,
            known,
            None,
            &JudgeOptions::default(),
            &mut warnings,
        )
        .into_iter()
        .map(|verdict| (verdict.id, verdict.verdict))
        .collect()
    }

    fn merge_reports(raw_filter: &str, reports: &[Value]) -> Result<Value, String> {
        // Metadata comes from the last run that initialized vka (any non-probe scenario),
        // not from the probe-only hal.probe run.
        let mut base = reports
            .iter()
            .rev()
            .find(|report| report_ran_vka_scenario(report))
            .or_else(|| reports.last())
            .cloned()
            .ok_or_else(|| "no reports to merge".to_string())?;
        let mut results = Vec::new();
        let mut seen = HashSet::new();
        let mut duration = 0.0f64;
        for report in reports {
            if let Some(v) = report
                .get("summary")
                .and_then(|s| s.get("duration_sec"))
                .and_then(Value::as_f64)
            {
                duration += v;
            }
            if let Some(rows) = report.get("results").and_then(Value::as_array) {
                for row in rows {
                    let id = row
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    if seen.insert(id) {
                        results.push(row.clone());
                    }
                }
            }
        }
        let mut passed = 0u64;
        let mut passed_fallback = 0u64;
        let mut failed = 0u64;
        let mut skipped = 0u64;
        for row in &results {
            match row.get("status").and_then(Value::as_str) {
                Some("PASS") => passed += 1,
                Some("PASS-FALLBACK") => {
                    passed += 1;
                    passed_fallback += 1;
                }
                Some("SKIP") => skipped += 1,
                _ => failed += 1,
            }
        }
        if let Some(obj) = base.as_object_mut() {
            obj.insert("filter".to_string(), Value::String(raw_filter.to_string()));
            obj.insert("results".to_string(), Value::Array(results));
            obj.insert(
                "summary".to_string(),
                json!({
                    "passed": passed,
                    "passed_fallback": passed_fallback,
                    "failed": failed,
                    "skipped": skipped,
                    "duration_sec": (duration * 1000.0).round() / 1000.0,
                }),
            );
        }
        let bcn_active = reports.iter().any(|report| {
            report
                .get("simulation")
                .and_then(|s| s.get("bcn_fallback_active"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        });
        if let Some(sim) = base.get_mut("simulation").and_then(Value::as_object_mut) {
            sim.insert("bcn_fallback_active".to_string(), Value::Bool(bcn_active));
        }
        Ok(base)
    }

    // The C runner always writes into a private temp directory, never directly to
    // --out: a crash or kill during a scenario therefore cannot leave an untagged
    // android/native report at --out. Only a report that was read back and tagged
    // desktop/software is written to --out.
    fn collect_run_reports<F>(
        jobs: &[Job],
        raw_filter: &str,
        mut run: F,
    ) -> Result<(Value, bool), String>
    where
        F: FnMut(&Job, &Path) -> Result<i32, String>,
    {
        let temp_dir = create_temp_dir()?;
        let result = (|| {
            let mut reports = Vec::new();
            let mut any_failed = false;
            for (idx, job) in jobs.iter().enumerate() {
                let path = temp_dir.join(format!("report-{idx}.json"));
                let rc = run(job, &path)?;
                if rc < 0 {
                    return Err(format!(
                        "conformance runner returned {rc} for {}",
                        job.filter
                    ));
                }
                let mut value = read_report(&path)?;
                tag_desktop_report(&mut value)?;
                annotate_env(&mut value, job);
                reports.push(value);
                if rc != 0 {
                    any_failed = true;
                }
            }
            let mut merged = if reports.len() == 1 {
                reports.pop().expect("one report")
            } else {
                merge_reports(raw_filter, &reports)?
            };
            if let Some(obj) = merged.as_object_mut() {
                obj.insert("filter".to_string(), Value::String(raw_filter.to_string()));
            }
            tag_desktop_report(&mut merged)?;
            Ok((merged, any_failed))
        })();
        let _ = fs::remove_dir_all(&temp_dir);
        result
    }

    fn reject_device_baseline(out: &Path) -> Result<(), String> {
        // A desktop report may never land in a device baseline directory. This
        // runs before anything is deleted or written so the old path is untouched.
        if is_device_baseline_path(out) {
            return Err(format!(
                "refusing to write desktop/software report to device baseline path {}; desktop reports are correctness-only and never device baselines",
                out.display()
            ));
        }
        Ok(())
    }

    fn remove_old_report(out: &Path) -> Result<(), String> {
        // A crash or failed init must not leave an older passing report at --out.
        match fs::remove_file(out) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("cannot remove old report {}: {e}", out.display())),
        }
    }

    #[cfg(feature = "native-replay")]
    pub fn real_main() -> Result<i32, String> {
        let args = parse_args()?;
        reject_device_baseline(&args.out)?;
        let tokens = parse_filter(&args.filter)?;
        let raw = args.filter.trim().to_string();
        remove_old_report(&args.out)?;
        desktop_host::preflight_vulkan()?;
        desktop_host::keep_rt_symbols();
        desktop_host::init_runtime();
        let scenarios = conformance::load_scenarios(&conformance::default_scenarios_path())
            .map_err(|err| err.to_string())?;
        let jobs = if args.direct {
            vec![direct_job(&raw, &scenarios, |key| std::env::var(key).ok())]
        } else {
            expand_jobs(&tokens, &scenarios)
        };

        let (report, _any_failed) = collect_run_reports(&jobs, &raw, |job, path| {
            if uses_child(&args, job) {
                run_child(job, path, &args)
            } else {
                run_one(
                    &job.filter,
                    path,
                    args.force_shadow,
                    args.force_bcn_fallback,
                    args.force_no_null_desc,
                )
            }
        })?;
        write_report(&args.out, &report)?;
        let known = load_known_for_report(&report)?;
        let report_view = conformance::Report::load(&args.out).map_err(|err| err.to_string())?;
        let verdicts = desktop_verdicts(&report_view, &scenarios, &known);
        let accepted = |row: &Value| {
            let id = row.get("id").and_then(Value::as_str).unwrap_or("");
            accepted_verdict(verdicts.get(id).map(String::as_str))
        };
        let rows = report_rows(&report);
        if let Err((code, msg)) = validate_results(&tokens, &rows, &accepted) {
            eprintln!("desktop-host: {msg}");
            return Ok(code);
        }
        Ok(0)
    }

    #[cfg(not(feature = "native-replay"))]
    pub fn real_main() -> Result<i32, String> {
        let args = parse_args()?;
        reject_device_baseline(&args.out)?;
        let _tokens = parse_filter(&args.filter)?;
        let _ = (
            args.force_shadow,
            args.force_bcn_fallback,
            args.force_no_null_desc,
            args.direct,
        );
        remove_old_report(&args.out)?;
        Err(
            "native C replay is not built; rebuild with --features native-replay \
             (testlab.py run --level 2 enables it)"
                .to_string(),
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn row(id: &str, status: &str) -> Value {
            json!({"id": id, "status": status, "detail": ""})
        }

        fn tokens(list: &[&str]) -> Vec<String> {
            list.iter().map(|s| (*s).to_string()).collect()
        }

        fn accepted(row: &Value) -> bool {
            conformance::judge::desktop_passed(row)
        }

        #[test]
        fn accepts_pass_rows_for_requested_ids() {
            let rows = vec![row("hal.probe", "PASS"), row("mem.alias", "PASS-FALLBACK")];
            assert!(
                validate_results(&tokens(&["hal.probe", "mem.alias"]), &rows, &accepted).is_ok()
            );
        }

        #[test]
        fn skip_exits_one() {
            let rows = vec![row("hal.probe", "PASS"), row("hal.adaptive", "SKIP")];
            let (code, msg) =
                validate_results(&tokens(&["hal.probe", "hal.adaptive"]), &rows, &accepted)
                    .expect_err("SKIP must fail");
            assert_eq!(code, 1);
            assert!(msg.contains("hal.adaptive"), "{msg}");
            assert!(msg.contains("did not run"), "{msg}");
        }

        #[test]
        fn fail_exits_one() {
            let rows = vec![row("mem.alias", "FAIL")];
            let (code, _) =
                validate_results(&tokens(&["mem.alias"]), &rows, &accepted).expect_err("FAIL");
            assert_eq!(code, 1);
        }

        #[test]
        fn unmatched_filter_exits_two() {
            let rows = vec![row("hal.probe", "PASS")];
            let (code, msg) =
                validate_results(&tokens(&["hal.probe", "mem.alais"]), &rows, &accepted)
                    .expect_err("unmatched id");
            assert_eq!(code, 2);
            assert!(msg.contains("mem.alais"), "{msg}");
            assert!(msg.contains("matched no scenario"), "{msg}");
        }

        #[test]
        fn empty_report_exits_two() {
            let (code, _) =
                validate_results(&tokens(&["nothing.here"]), &[], &accepted).expect_err("no rows");
            assert_eq!(code, 2);
        }

        #[test]
        fn merge_keeps_vka_run_metadata() {
            let probe = json!({
                "results": [row("hal.probe", "PASS")],
                "simulation": {"bcn_fallback_active": false},
            });
            let adaptive = json!({
                "results": [row("hal.adaptive", "PASS")],
                "simulation": {"bcn_fallback_active": true},
            });
            let merged = merge_reports("hal.probe,hal.adaptive", &[probe, adaptive]).unwrap();
            assert_eq!(merged["simulation"]["bcn_fallback_active"], json!(true));
        }

        #[test]
        fn empty_and_comma_only_filters_are_rejected() {
            let err = parse_filter("").expect_err("empty filter");
            assert!(err.contains("--filter is empty"), "{err}");
            let err = parse_filter(" , , ").expect_err("comma-only filter");
            assert!(err.contains("has no scenario ids"), "{err}");
            assert_eq!(
                parse_filter("hal.probe, mem.alias").expect("ids"),
                tokens(&["hal.probe", "mem.alias"])
            );
        }

        #[test]
        fn scenario_env_jobs_isolate_the_scenario_that_asks_for_env() {
            let dir = new_temp_dir("env-jobs");
            let path = dir.join("scenarios.toml");
            fs::write(
                &path,
                "schema = \"peanuts-testlab-scenarios/1\"\n\n\
                 [scenario.\"a.one\"]\nversion = 1\nsource = \"x:run_a\"\n\n\
                 [scenario.\"test.env\"]\nversion = 1\nsource = \"x:run_b\"\n\
                 env = { DM_VK_PSO_ASYNC = \"2\" }\n",
            )
            .expect("write scenarios");
            let scenarios = conformance::load_scenarios(&path).expect("scenarios");
            let jobs = expand_jobs(&tokens(&["a.one", "test"]), &scenarios);
            assert_eq!(
                jobs,
                vec![
                    Job {
                        filter: "a.one".to_string(),
                        env: Vec::new(),
                    },
                    Job {
                        filter: "test.env".to_string(),
                        env: vec![("DM_VK_PSO_ASYNC".to_string(), "2".to_string())],
                    },
                ]
            );
            let mut report = json!({
                "results": [row("a.one", "PASS"), row("test.env", "PASS")],
            });
            annotate_env(&mut report, &jobs[1]);
            assert!(report["results"][0].get("env").is_none());
            assert_eq!(report["results"][1]["env"], json!({"DM_VK_PSO_ASYNC": "2"}));
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn direct_mode_annotates_only_env_the_process_actually_has() {
            let dir = new_temp_dir("direct-env");
            let path = dir.join("scenarios.toml");
            fs::write(
                &path,
                "schema = \"peanuts-testlab-scenarios/1\"\n\n\
                 [scenario.\"test.env\"]\nversion = 1\nsource = \"x:run_a\"\n\
                 env = { DM_VK_PSO_ASYNC = \"2\" }\n\n\
                 [scenario.\"test.plain\"]\nversion = 1\nsource = \"x:run_b\"\n",
            )
            .expect("write scenarios");
            let scenarios = conformance::load_scenarios(&path).expect("scenarios");
            let matching = direct_job("test.env", &scenarios, |key| {
                (key == "DM_VK_PSO_ASYNC").then(|| "2".to_string())
            });
            assert_eq!(
                matching.env,
                vec![("DM_VK_PSO_ASYNC".to_string(), "2".to_string())]
            );
            let mut report = json!({"results": [row("test.env", "PASS")]});
            annotate_env(&mut report, &matching);
            assert_eq!(report["results"][0]["env"], json!({"DM_VK_PSO_ASYNC": "2"}));

            let mismatched = direct_job("test.env", &scenarios, |key| {
                (key == "DM_VK_PSO_ASYNC").then(|| "1".to_string())
            });
            assert!(mismatched.env.is_empty());
            let mut report = json!({"results": [row("test.env", "PASS")]});
            annotate_env(&mut report, &mismatched);
            assert!(report["results"][0].get("env").is_none());

            let plain = direct_job("test.plain", &scenarios, |_| Some("1".to_string()));
            assert!(plain.env.is_empty());
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn child_command_applies_exactly_the_job_env() {
            let args = Args {
                filter: String::new(),
                out: PathBuf::new(),
                force_shadow: true,
                force_bcn_fallback: false,
                force_no_null_desc: true,
                direct: false,
            };
            let job = Job {
                filter: "pipe.bake_once".to_string(),
                env: vec![
                    ("DM_VK_PCACHE".to_string(), "0".to_string()),
                    ("DM_VK_PSO_ASYNC".to_string(), "2".to_string()),
                ],
            };
            let out = Path::new("report.json");
            let cmd = child_command(&job, out, &args).expect("child command");
            let envs: std::collections::BTreeMap<String, String> = cmd
                .get_envs()
                .filter_map(|(key, value)| {
                    Some((key.to_str()?.to_string(), value?.to_str()?.to_string()))
                })
                .collect();
            assert_eq!(envs.len(), job.env.len());
            for (key, value) in &job.env {
                assert_eq!(envs.get(key), Some(value));
            }
            let argv: Vec<String> = cmd
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            assert_eq!(
                argv[argv.iter().position(|a| a == "--filter").unwrap() + 1],
                "pipe.bake_once"
            );
            assert_eq!(
                argv[argv.iter().position(|a| a == "--out").unwrap() + 1],
                "report.json"
            );
            assert!(argv.contains(&"--direct".to_string()));
            assert!(argv.contains(&"--force-shadow".to_string()));
            assert!(argv.contains(&"--force-no-null-desc".to_string()));
            assert!(!argv.contains(&"--force-bcn-fallback".to_string()));
        }

        #[test]
        fn only_env_jobs_outside_direct_run_a_child_process() {
            let args = |direct| Args {
                filter: String::new(),
                out: PathBuf::new(),
                force_shadow: false,
                force_bcn_fallback: false,
                force_no_null_desc: false,
                direct,
            };
            let env_job = Job {
                filter: "pipe.bake_once".to_string(),
                env: vec![("DM_VK_PSO_ASYNC".to_string(), "2".to_string())],
            };
            let plain_job = Job {
                filter: "hal.probe".to_string(),
                env: Vec::new(),
            };
            assert!(!uses_child(&args(false), &plain_job));
            assert!(uses_child(&args(false), &env_job));
            assert!(!uses_child(&args(true), &env_job));
        }

        #[test]
        #[cfg(feature = "native-replay")]
        fn a_crashed_child_names_the_scenario_and_signal() {
            use std::os::unix::process::ExitStatusExt;
            let crashed = child_exit("pipe.bake_once", std::process::ExitStatus::from_raw(11))
                .expect_err("a signal is a crash");
            assert_eq!(crashed, "scenario pipe.bake_once crashed (signal 11)");
            assert_eq!(
                child_exit("pipe.bake_once", std::process::ExitStatus::from_raw(0)),
                Ok(0)
            );
            assert_eq!(
                child_exit("pipe.bake_once", std::process::ExitStatus::from_raw(1 << 8)),
                Ok(1)
            );
        }

        #[test]
        fn accepted_verdicts_are_the_ones_the_judge_passes() {
            for verdict in ["KNOWN", "FIXED", "PASS"] {
                assert!(accepted_verdict(Some(verdict)), "{verdict}");
            }
            for verdict in [
                "NEW-FAIL",
                "NEW-SKIP",
                "REGRESSION",
                "REGRESSION?",
                "SKIP",
                "NOT-RUN",
            ] {
                assert!(!accepted_verdict(Some(verdict)), "{verdict}");
            }
            assert!(!accepted_verdict(None));
        }

        #[test]
        fn device_baseline_output_paths_are_refused() {
            let dir = new_temp_dir("baseline-guard");
            let baseline = dir
                .join("tests")
                .join("conformance")
                .join("baselines")
                .join("qualcommstock.json");
            fs::create_dir_all(baseline.parent().expect("baseline parent")).expect("create dir");
            fs::write(&baseline, "{}\n").expect("write baseline");
            let err = reject_device_baseline(&baseline).expect_err("device baseline path");
            assert!(err.contains("device baseline path"), "{err}");
            reject_device_baseline(&dir.join("desktop.json")).expect("desktop report path");
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn write_report_refuses_missing_parent_dotdot_symlink_into_baselines() {
            let dir = new_temp_dir("write-recheck");
            let baselines = dir.join("tests").join("conformance").join("baselines");
            fs::create_dir_all(&baselines).expect("create baselines");
            let baseline = baselines.join("qualcommstock.json");
            let baseline_bytes = b"{\"baseline_marker\":true}\n";
            fs::write(&baseline, baseline_bytes).expect("write baseline");
            let link = dir.join("link");
            std::os::unix::fs::symlink(&baselines, &link).expect("symlink baselines");

            let out = dir
                .join("missing")
                .join("..")
                .join("link")
                .join("qualcommstock.json");
            let err = write_report(&out, &json!({"platform": "desktop"}))
                .expect_err("write_report must refuse a resolved baseline path");
            assert!(err.contains("device baseline path"), "{err}");
            assert_eq!(
                fs::read(&baseline).expect("read baseline"),
                baseline_bytes,
                "refusal modified the existing baseline"
            );
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn tags_llvmpipe_report_as_desktop_software() {
            let mut report = json!({
                "platform": "android",
                "vulkan_impl": "native",
                "arch": "x86_64",
                "device": {
                    "gpu_renderer": "llvmpipe (LLVM 20.1.2, 256 bits)",
                    "driver_name": "llvmpipe",
                    "selected_backend": "GenericFallback",
                },
                "driver_profile": {"gpu_name": "llvmpipe (LLVM 20.1.2, 256 bits)"},
                "results": [row("hal.probe", "PASS")],
            });
            tag_desktop_report(&mut report).expect("tag");
            assert_eq!(report["platform"], json!("desktop"));
            assert_eq!(report["vulkan_impl"], json!("software:llvmpipe"));
            assert_eq!(report["arch"], json!("x86_64"));
            assert_eq!(
                report["device"]["selected_backend"],
                json!("GenericFallback")
            );
        }

        #[test]
        fn tags_other_software_drivers() {
            let mut report = json!({
                "platform": "android",
                "vulkan_impl": "native",
                "device": {"driver_name": "swiftshader"},
            });
            tag_desktop_report(&mut report).expect("tag");
            assert_eq!(report["vulkan_impl"], json!("software:swiftshader"));
            let mut hardware = json!({
                "platform": "android",
                "vulkan_impl": "native",
                "device": {"gpu_renderer": "AMD Radeon 780M Graphics (RADV PHOENIX)"},
            });
            let err = tag_desktop_report(&mut hardware).expect_err("hardware must be refused");
            assert!(err.contains("requires a software Vulkan driver"), "{err}");
            assert_eq!(hardware["platform"], json!("android"));
            assert_eq!(hardware["vulkan_impl"], json!("native"));
        }

        #[test]
        fn tags_moltenvk_report_as_desktop_translation() {
            let mut report = json!({
                "platform": "android",
                "vulkan_impl": "native",
                "arch": "aarch64",
                "device": {"gpu_renderer": "Apple M2", "driver_name": "MoltenVK"},
                "driver_profile": {"gpu_name": "Apple M2", "driver_info": "1.4.2"},
                "results": [row("hal.probe", "PASS")],
            });
            tag_desktop_report(&mut report).expect("tag");
            assert_eq!(report["platform"], json!("desktop"));
            assert_eq!(report["vulkan_impl"], json!("translation:moltenvk"));
            assert_eq!(report["device"]["gpu_renderer"], json!("Apple M2"));
        }

        fn new_temp_dir(prefix: &str) -> PathBuf {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "desktop-host-{prefix}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("temp dir");
            dir
        }

        #[test]
        fn single_id_runner_writes_only_to_a_temp_dir_and_crash_leaves_no_out_report() {
            let dir = new_temp_dir("crash");
            let out = dir.join("out.json");
            let mut seen: Vec<PathBuf> = Vec::new();
            let jobs = expand_jobs(
                &tokens(&["hal.probe"]),
                &conformance::load_scenarios(&conformance::default_scenarios_path())
                    .expect("scenarios"),
            );
            let result = collect_run_reports(&jobs, "hal.probe", |_job, path| {
                seen.push(path.to_path_buf());
                fs::write(
                    path,
                    "{\"platform\":\"android\",\"vulkan_impl\":\"native\",\"results\":[]}\n",
                )
                .expect("write raw report");
                Err("conformance runner crashed".to_string())
            });
            assert!(result.is_err(), "a crash must fail the run");
            assert_eq!(seen.len(), 1);
            assert_ne!(seen[0], out, "the C runner must not write to --out");
            assert!(!out.exists(), "a crash must leave no report at --out");
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn single_id_report_is_tagged_desktop_before_it_reaches_out() {
            let dir = new_temp_dir("tagged");
            let out = dir.join("out.json");
            let mut runner_path = PathBuf::new();
            let jobs = expand_jobs(
                &tokens(&["hal.probe"]),
                &conformance::load_scenarios(&conformance::default_scenarios_path())
                    .expect("scenarios"),
            );
            let (report, any_failed) =
                collect_run_reports(&jobs, "hal.probe", |_job, path| {
                    runner_path = path.to_path_buf();
                    assert!(!out.exists(), "old --out must be gone while the runner runs");
                    fs::write(
                        path,
                        "{\"platform\":\"android\",\"vulkan_impl\":\"native\",\"device\":{\"gpu_renderer\":\"llvmpipe (LLVM 20.1.2, 256 bits)\"},\"results\":[{\"id\":\"hal.probe\",\"status\":\"PASS\"}]}\n",
                    )
                    .expect("write raw report");
                    Ok(0)
                })
                .expect("collect report");
            assert!(!any_failed);
            assert_ne!(runner_path, out);
            assert_eq!(report["platform"], json!("desktop"));
            assert_eq!(report["vulkan_impl"], json!("software:llvmpipe"));
            write_report(&out, &report).expect("write tagged report");
            let written = read_report(&out).expect("read tagged report");
            assert_eq!(written["platform"], json!("desktop"));
            assert_eq!(written["vulkan_impl"], json!("software:llvmpipe"));
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn real_main() -> Result<i32, String> {
    linux::real_main()
}
