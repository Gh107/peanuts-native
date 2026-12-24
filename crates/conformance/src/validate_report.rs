use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path};

use serde_json::Value;

use crate::error::{InputError, display_path};
use crate::judge::{
    JudgeOptions, VERDICTS, VerdictRow, format_counts, judge_report, row_is_legacy,
};
use crate::known::load_known;
use crate::report::{Report, validate_report};
use crate::scenarios::{Scenarios, load_scenarios};
use crate::state::{
    compare_device_states, load_state_sidecar, report_injected, state_sidecar_path,
    state_thermal_throttled,
};
use crate::value::{as_number, fmt_metric, quote_str, value_text};
use crate::warnings::WarningSink;

pub const MAX_REPORT_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_FIELD_CHARS: usize = 200;
const MIN_SUFFIX_MODEL_CHARS: usize = 4;

pub const CERTIFIED_HEADER: [&str; 8] = [
    "device_key",
    "model",
    "gpu",
    "driver",
    "ram_gb",
    "owner",
    "perf_mode",
    "notes",
];

pub const TSV_COLUMNS: &[&str] = &[
    "report",
    "model",
    "soc",
    "gpu",
    "backend",
    "driver",
    "ram_mb",
    "memory",
    "thermal_start",
    "charging",
    "app_version",
    "commit",
    "platform",
    "simulated",
    "injected",
    "vulkan_impl",
    "labels",
    "scenarios",
    "registry",
    "missing",
    "unknown",
    "stale_version",
    "KNOWN",
    "NEW-FAIL",
    "FIXED",
    "NEW-SKIP",
    "REGRESSION",
    "REGRESSION?",
    "PASS",
    "SKIP",
    "NOT-RUN",
    "baseline",
    "overall",
    "error",
];

pub const MD_COLUMNS: [&str; 9] = [
    "Device",
    "SoC / API / Hz",
    "GPU & Driver",
    "Wave",
    "Result",
    "`bcn_mask` / Mem Strategy",
    "`perf.soak` FPS (CPU / GPU ms)",
    "`mem.leak_10k` RSS Delta",
    "`fg.chain_smoke` Delta",
];

const MD_SEPARATOR: &str = "|---|---|---|---|---|---|---|---:|---:|";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Tsv,
    Markdown,
}

impl OutputFormat {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "text" => Some(Self::Text),
            "tsv" => Some(Self::Tsv),
            "md" | "markdown" => Some(Self::Markdown),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertifiedRow {
    pub device_key: String,
    pub model: String,
}

pub fn load_certified(path: &Path) -> Result<Vec<CertifiedRow>, InputError> {
    let text = fs::read_to_string(path).map_err(|err| {
        InputError::new(format!(
            "cannot read certified devices {}: {}",
            display_path(path),
            err
        ))
    })?;
    let where_path = display_path(path);
    let mut rows: Vec<CertifiedRow> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (index, line) in text.lines().enumerate() {
        let lineno = index + 1;
        let stripped = line.trim();
        if stripped.is_empty() || stripped.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
        let is_header = cols.len() == CERTIFIED_HEADER.len()
            && cols
                .iter()
                .zip(CERTIFIED_HEADER.iter())
                .all(|(col, header)| col == header);
        if is_header {
            continue;
        }
        if cols.len() != CERTIFIED_HEADER.len() {
            return Err(InputError::new(format!(
                "{}:{}: expected {} tab-separated columns, got {}",
                where_path,
                lineno,
                CERTIFIED_HEADER.len(),
                cols.len()
            )));
        }
        for (col, name) in cols.iter().zip(CERTIFIED_HEADER.iter()) {
            if col.is_empty() {
                return Err(InputError::new(format!(
                    "{}:{}: empty {}",
                    where_path, lineno, name
                )));
            }
        }
        let device_key = cols[0].trim();
        if device_key.chars().any(char::is_whitespace) {
            return Err(InputError::new(format!(
                "{}:{}: device_key must not contain whitespace",
                where_path, lineno
            )));
        }
        let ram_ok = cols[4]
            .parse::<f64>()
            .is_ok_and(|ram_gb| ram_gb.is_finite() && ram_gb > 0.0);
        if !ram_ok {
            return Err(InputError::new(format!(
                "{}:{}: ram_gb is not a positive number",
                where_path, lineno
            )));
        }
        if !seen.insert(device_key.to_string()) {
            return Err(InputError::new(format!(
                "{}:{}: duplicate device_key {}",
                where_path,
                lineno,
                quote_str(device_key)
            )));
        }
        rows.push(CertifiedRow {
            device_key: device_key.to_string(),
            model: cols[1].to_string(),
        });
    }
    if rows.is_empty() {
        return Err(InputError::new(format!(
            "{}: no certified device rows",
            where_path
        )));
    }
    Ok(rows)
}

pub fn model_matches(certified_model: &str, report_model: &str) -> bool {
    let certified = certified_model.trim().to_lowercase();
    let report = report_model.trim().to_lowercase();
    if certified.is_empty() || report.is_empty() {
        return false;
    }
    if certified == report {
        return true;
    }
    // A manufacturer prefix may be missing on one side ("Pixel 10" / "Google Pixel 10"), but a
    // bare "6" or "10" must not select another device's baseline.
    let suffix_of = |long: &str, short: &str| {
        short.chars().count() >= MIN_SUFFIX_MODEL_CHARS && long.ends_with(&format!(" {}", short))
    };
    suffix_of(&report, &certified) || suffix_of(&certified, &report)
}

fn safe_device_key(key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    if key
        .chars()
        .any(|ch| matches!(ch, '/' | '\\' | ':' | '\0') || ch.is_control())
    {
        return false;
    }
    let mut parts = Path::new(key).components();
    matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(part)), None) if part.to_str() == Some(key)
    )
}

fn is_format_char(ch: char) -> bool {
    // Unicode general category Cf (format), which includes the bidi controls.
    matches!(
        ch as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else if !is_format_char(ch) {
            out.push(ch);
        }
    }
    truncate_chars(out.trim(), MAX_FIELD_CHARS)
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let keep = limit.saturating_sub(3);
    let mut out: String = text.chars().take(keep).collect();
    out.push_str("...");
    out
}

fn display_or_missing(value: Option<String>) -> String {
    match value {
        Some(text) if !text.is_empty() => one_line(&text),
        _ => "missing".to_string(),
    }
}

fn summarize(items: &[String], limit: usize) -> String {
    if items.is_empty() {
        return "none".to_string();
    }
    let shown = items
        .iter()
        .take(limit)
        .map(|item| one_line(item))
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > limit {
        format!("{shown}, +{} more", items.len() - limit)
    } else {
        shown
    }
}

fn push_unique(items: &mut Vec<String>, value: String) {
    if !value.is_empty() && !items.contains(&value) {
        items.push(value);
    }
}

fn valid_desktop_tag(raw: &str) -> bool {
    raw == "translation:moltenvk"
        || raw
            .strip_prefix("software:")
            .is_some_and(|suffix| !suffix.trim().is_empty())
}

fn load_report_capped(path: &Path) -> Result<Report, InputError> {
    let read_error = |err: std::io::Error| {
        InputError::new(format!(
            "cannot read report {}: {}",
            display_path(path),
            err
        ))
    };
    let file = fs::File::open(path).map_err(read_error)?;
    let size = file.metadata().map_err(read_error)?.len();
    if size > MAX_REPORT_BYTES {
        return Err(InputError::new(format!(
            "report {} is {} bytes, over the {} byte cap",
            display_path(path),
            size,
            MAX_REPORT_BYTES
        )));
    }
    // The size above can be stale or zero for special files, so the read itself is capped too.
    let mut bytes = Vec::new();
    file.take(MAX_REPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    if bytes.len() as u64 > MAX_REPORT_BYTES {
        return Err(InputError::new(format!(
            "report {} is over the {} byte cap",
            display_path(path),
            MAX_REPORT_BYTES
        )));
    }
    let text = String::from_utf8(bytes).map_err(|err| {
        InputError::new(format!(
            "invalid UTF-8 in report {}: {}",
            display_path(path),
            err
        ))
    })?;
    let raw: Value = serde_json::from_str(&text).map_err(|err| {
        InputError::new(format!(
            "invalid JSON in report {}: {}",
            display_path(path),
            err
        ))
    })?;
    validate_report(path, raw)
}

fn sanitize_error(message: &str, path: &Path, label: &str) -> String {
    let path_text = display_path(path);
    let replaced = if path_text.is_empty() {
        message.to_string()
    } else {
        message.replace(&path_text, label)
    };
    one_line(&replaced)
}

fn string_field(value: Option<&Value>, key: &str) -> Option<String> {
    value
        .and_then(|item| item.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn non_null_field<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    value
        .and_then(|item| item.get(key))
        .filter(|item| !item.is_null())
}

fn row_version(row: &Value) -> i64 {
    match row.get("version") {
        None => 1,
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_u64().map(|value| value as i64))
            .unwrap_or(1),
        _ => 1,
    }
}

enum Row {
    Valid(Box<ValidRow>),
    Invalid { label: String, message: String },
}

struct ValidRow {
    label: String,
    model: String,
    soc: String,
    gpu: String,
    backend: String,
    driver: String,
    ram_cell: String,
    ram_display: String,
    memory_cell: String,
    memory_display: String,
    thermal_cell: String,
    charging_cell: String,
    app_version: String,
    commit: String,
    platform: String,
    simulated: bool,
    injected: String,
    vulkan_impl: String,
    labels: String,
    suite_display: String,
    scenarios_count: usize,
    registry_count: usize,
    missing: Vec<String>,
    unknown: Vec<String>,
    stale_versions: Vec<String>,
    baseline_cell: String,
    baseline_display: String,
    counts_line: String,
    verdict_counts: Vec<(String, usize)>,
    non_pass: Vec<String>,
    markdown: Vec<String>,
    overall: String,
    overall_line: String,
    exit_code: i32,
}

impl Row {
    fn invalid(label: &str, message: String) -> Self {
        Self::Invalid {
            label: one_line(label),
            message: one_line(&message),
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Invalid { label, message } => {
                format!("report: {label}\noverall: INVALID ({message})\n")
            }
            Self::Valid(row) => {
                let non_pass = if row.non_pass.is_empty() {
                    "non-pass: none".to_string()
                } else {
                    row.non_pass
                        .iter()
                        .map(|line| format!("non-pass: {}", one_line(line)))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                format!(
                    "report: {}\ndevice: model={} | soc={} | gpu={} | backend={} | driver={} | ram={} | memory={}\nbuild: app={} | commit={}\nsuite: {}\nbaseline: {}\n{}\n{}\nlabels: {}\n{}\n",
                    row.label,
                    row.model,
                    row.soc,
                    row.gpu,
                    row.backend,
                    row.driver,
                    row.ram_display,
                    row.memory_display,
                    row.app_version,
                    row.commit,
                    row.suite_display,
                    row.baseline_display,
                    row.counts_line,
                    non_pass,
                    row.labels,
                    row.overall_line
                )
            }
        }
    }

    fn cells(&self) -> Vec<String> {
        match self {
            Self::Invalid { label, message } => {
                let mut cells = vec![String::new(); TSV_COLUMNS.len()];
                cells[0] = label.clone();
                let overall_index = TSV_COLUMNS
                    .iter()
                    .position(|column| *column == "overall")
                    .unwrap_or(TSV_COLUMNS.len() - 2);
                cells[overall_index] = "INVALID".to_string();
                cells[TSV_COLUMNS.len() - 1] = message.clone();
                cells
            }
            Self::Valid(row) => {
                let mut cells = vec![
                    row.label.clone(),
                    row.model.clone(),
                    row.soc.clone(),
                    row.gpu.clone(),
                    row.backend.clone(),
                    row.driver.clone(),
                    row.ram_cell.clone(),
                    row.memory_cell.clone(),
                    row.thermal_cell.clone(),
                    row.charging_cell.clone(),
                    row.app_version.clone(),
                    row.commit.clone(),
                    row.platform.clone(),
                    if row.simulated { "yes" } else { "no" }.to_string(),
                    if row.injected.is_empty() {
                        "-".to_string()
                    } else {
                        row.injected.clone()
                    },
                    if row.vulkan_impl.is_empty() {
                        "-".to_string()
                    } else {
                        row.vulkan_impl.clone()
                    },
                    row.labels.clone(),
                    row.scenarios_count.to_string(),
                    row.registry_count.to_string(),
                    summarize(&row.missing, 50),
                    summarize(&row.unknown, 50),
                    summarize(&row.stale_versions, 50),
                ];
                for (_, count) in &row.verdict_counts {
                    cells.push(count.to_string());
                }
                cells.push(row.baseline_cell.clone());
                cells.push(row.overall.clone());
                cells.push(String::new());
                cells
            }
        }
    }

    fn markdown_cells(&self) -> Vec<String> {
        match self {
            Self::Invalid { label, message } => {
                let mut cells = vec!["-".to_string(); MD_COLUMNS.len()];
                cells[0] = label.clone();
                cells[4] = one_line(&format!("INVALID ({message})"));
                cells
            }
            Self::Valid(row) => row.markdown.clone(),
        }
    }
}

fn verdict_count(verdicts: &[VerdictRow], name: &str) -> usize {
    verdicts.iter().filter(|row| row.verdict == name).count()
}

fn result_row<'a>(report: &'a Report, id: &str) -> Option<&'a Value> {
    report
        .results()
        .iter()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
}

fn metric_value<'a>(row: &'a Value, name: &str) -> Option<&'a Value> {
    row.get("metrics")
        .and_then(|metrics| metrics.get(name))
        .filter(|value| !value.is_null())
}

fn metric_display(row: &Value, name: &str) -> Option<String> {
    metric_value(row, name).map(|value| fmt_metric(Some(value)))
}

fn result_status(row: &Value) -> String {
    row.get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or("missing")
        .to_string()
}

fn signed_mib(row: &Value, name: &str) -> Option<String> {
    let number = as_number(metric_value(row, name))?;
    if number > 0.0005 {
        Some(format!("+{number:.3} MiB"))
    } else if number < -0.0005 {
        Some(format!("{number:.3} MiB"))
    } else {
        Some("0.000 MiB".to_string())
    }
}

fn format_number(number: f64) -> String {
    if number.fract() == 0.0 {
        format!("{number:.0}")
    } else {
        format!("{number}")
    }
}

fn status_suffix(status: &str, text: &str) -> String {
    if status == "PASS" || status == "PASS-FALLBACK" {
        text.to_string()
    } else {
        format!("{text} [{status}]")
    }
}

fn extract_bcn_mask(report: &Report) -> Option<String> {
    for row in report.results() {
        let Some(detail) = row.get("detail").and_then(Value::as_str) else {
            continue;
        };
        let Some(index) = detail.find("bcn_mask=") else {
            continue;
        };
        let rest = &detail[index + "bcn_mask=".len()..];
        let mask: String = rest
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, 'x' | 'X'))
            .collect();
        if !mask.is_empty() {
            return Some(mask);
        }
    }
    None
}

fn markdown_so_cell(soc: &str, device: Option<&Value>) -> String {
    let soc_text = if soc.is_empty() {
        "missing".to_string()
    } else {
        one_line(soc)
    };
    let mut parts = vec![soc_text];
    if let Some(api) = non_null_field(device, "android_api") {
        parts.push(format!("API {}", one_line(&value_text(api))));
    }
    if let Some(hz_value) = non_null_field(device, "refresh_hz") {
        if let Some(hz) = as_number(Some(hz_value)).filter(|value| *value > 0.0) {
            parts.push(format!("{} Hz", format_number(hz)));
        }
    }
    one_line(&parts.join(" / "))
}

fn markdown_gpu_driver_cell(gpu: &str, backend: &str, driver: &str) -> String {
    let text = |value: &str| {
        if value.is_empty() {
            "missing".to_string()
        } else {
            one_line(value)
        }
    };
    one_line(&format!(
        "{} ({}, {})",
        text(gpu),
        text(backend),
        text(driver)
    ))
}

fn markdown_result_cell(verdicts: &[VerdictRow]) -> String {
    let total = verdicts.len();
    let passed = verdict_count(verdicts, "PASS") + verdict_count(verdicts, "FIXED");
    let skipped = verdict_count(verdicts, "SKIP") + verdict_count(verdicts, "NOT-RUN");
    let mut parts = vec![format!("{passed}/{total} PASS")];
    if skipped > 0 {
        parts.push(format!("{skipped} SKIP"));
    }
    let problems: Vec<String> = ["KNOWN", "NEW-FAIL", "NEW-SKIP", "REGRESSION", "REGRESSION?"]
        .iter()
        .filter_map(|name| {
            let count = verdict_count(verdicts, name);
            (count > 0).then(|| format!("{name}={count}"))
        })
        .collect();
    if !problems.is_empty() {
        parts.push(format!("({})", problems.join(", ")));
    }
    one_line(&parts.join(" "))
}

fn markdown_bcn_memory_cell(
    report: &Report,
    device: Option<&Value>,
    profile: Option<&Value>,
) -> String {
    let memory = string_field(device, "memory_strategy")
        .or_else(|| string_field(profile, "memory_strategy"))
        .map(|text| one_line(&text))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "missing".to_string());
    match extract_bcn_mask(report) {
        Some(mask) => one_line(&format!("{mask} / {memory}")),
        None => memory,
    }
}

fn markdown_perf_cell(report: &Report) -> String {
    let Some(row) = result_row(report, "perf.soak") else {
        return "missing".to_string();
    };
    let status = result_status(row);
    if status == "SKIP" {
        return "SKIP".to_string();
    }
    let fps = metric_display(row, "fps_avg");
    let cpu = metric_display(row, "cpu_frame_ms");
    let gpu = metric_display(row, "gpu_frame_ms");
    let mut text = match fps {
        Some(value) => value,
        None => format!("status={status}"),
    };
    match (cpu.as_deref(), gpu.as_deref()) {
        (Some(cpu), Some(gpu)) => text = format!("{text} ({cpu} / {gpu} ms)"),
        (Some(cpu), None) => text = format!("{text} ({cpu} ms CPU)"),
        (None, Some(gpu)) => text = format!("{text} ({gpu} ms GPU)"),
        (None, None) => {}
    }
    one_line(&status_suffix(&status, &text))
}

fn markdown_mem_cell(report: &Report) -> String {
    let Some(row) = result_row(report, "mem.leak_10k") else {
        return "missing".to_string();
    };
    let status = result_status(row);
    if status == "SKIP" {
        return "SKIP".to_string();
    }
    let rss = signed_mib(row, "rss_delta_mb");
    let placed =
        metric_display(row, "placed_delta_b").map(|value| format!("placed_delta={value} B"));
    let mut text = match (rss, placed) {
        (Some(rss), Some(placed)) => format!("{rss} ({placed})"),
        (Some(rss), None) => rss,
        (None, Some(placed)) => placed,
        (None, None) => format!("status={status}"),
    };
    text = status_suffix(&status, &text);
    one_line(&text)
}

fn markdown_fg_cell(report: &Report) -> String {
    let Some(row) = result_row(report, "fg.chain_smoke") else {
        return "missing".to_string();
    };
    let status = result_status(row);
    if status == "SKIP" {
        return "SKIP".to_string();
    }
    let rss = signed_mib(row, "rss_delta_mb");
    let hits = metric_display(row, "pcache_hits").map(|value| format!("hits={value}"));
    let mut text = match (rss, hits) {
        (Some(rss), Some(hits)) => format!("{rss} ({hits})"),
        (Some(rss), None) => rss,
        (None, Some(hits)) => hits,
        (None, None) => format!("status={status}"),
    };
    text = status_suffix(&status, &text);
    one_line(&text)
}

fn escape_markdown(cell: &str) -> String {
    // Cells come from untrusted report fields. Escape the ASCII punctuation
    // Markdown/GFM treats specially and HTML-encode &, < and >. GitHub links
    // @mentions and #123 references in the rendered HTML, after the Markdown
    // escapes are resolved, so "\\@name" and "\\#1" still link (checked against
    // GitHub's Markdown renderer). Those two characters are therefore wrapped
    // in an element that splits the text node: "<span>@</span>name" renders as
    // a literal @ and does not mention. The ":" of "://" and the "." of "www."
    // are backslash escaped so pasted values do not become clickable links, and the
    // "-" of "GH-123" is wrapped like "#" (GitHub links it as an issue reference).
    let text = one_line(cell);
    if text.is_empty() {
        return "-".to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 16);
    for (index, &ch) in chars.iter().enumerate() {
        let url_colon = ch == ':' && chars.get(index + 1) == Some(&'/');
        let www_dot = ch == '.'
            && index >= 3
            && chars[index - 3..index]
                .iter()
                .collect::<String>()
                .eq_ignore_ascii_case("www");
        // GitHub also links "GH-123" as an issue reference.
        let gh_dash = ch == '-'
            && index >= 2
            && chars.get(index + 1).is_some_and(char::is_ascii_digit)
            && chars[index - 2..index]
                .iter()
                .collect::<String>()
                .eq_ignore_ascii_case("gh");
        match ch {
            '&' => out.push_str("&amp;"),
            '-' if gh_dash => out.push_str("<span>-</span>"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '@' => out.push_str("<span>@</span>"),
            '#' => out.push_str("<span>#</span>"),
            '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '!' | '|' | '~' | '{' | '}' | '$'
            | '^' => {
                out.push('\\');
                out.push(ch);
            }
            _ if url_colon || www_dot => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn fenced_text(content: &str) -> String {
    let mut longest = 0usize;
    let mut current = 0usize;
    for ch in content.chars() {
        if ch == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    let fence = "`".repeat(longest.max(2) + 1);
    let body = if content.ends_with('\n') {
        content.to_string()
    } else {
        format!("{content}\n")
    };
    format!("{fence}text\n{body}{fence}\n")
}

fn default_label(path: &str) -> String {
    display_path(Path::new(path))
}

fn check_report(
    label: &str,
    path: &Path,
    scenarios: &Scenarios,
    known_dir: &Path,
    certified: &[CertifiedRow],
    baselines_dir: &Path,
) -> Result<Row, InputError> {
    let report = match load_report_capped(path) {
        Ok(report) => report,
        Err(err) => {
            return Ok(Row::invalid(
                label,
                sanitize_error(&err.to_string(), path, label),
            ));
        }
    };
    // The sidecar sits next to a tester's report in a folder or beside a single JSON, so it gets the
    // same size cap as the report before it is read into memory.
    if let Some(sidecar) = state_sidecar_path(path) {
        if let Ok(meta) = fs::metadata(&sidecar) {
            if meta.len() > MAX_REPORT_BYTES {
                return Ok(Row::invalid(
                    label,
                    format!(
                        "device state sidecar for {} is {} bytes, over the {} byte cap",
                        label,
                        meta.len(),
                        MAX_REPORT_BYTES
                    ),
                ));
            }
        }
    }
    let state = match load_state_sidecar(path) {
        Ok(state) => state,
        Err(err) => {
            return Ok(Row::invalid(
                label,
                sanitize_error(&err.to_string(), path, label),
            ));
        }
    };
    let key = match report.device_key() {
        Ok(key) => key,
        Err(err) => {
            return Ok(Row::invalid(
                label,
                sanitize_error(&err.to_string(), path, label),
            ));
        }
    };
    if !safe_device_key(&key) {
        return Ok(Row::invalid(
            label,
            format!("report has unusable device_key {}", quote_str(&key)),
        ));
    }
    let known = load_known(known_dir, &key)?;

    let device = report.get("device");
    let profile = report.get("driver_profile");
    let model_raw = string_field(device, "model").unwrap_or_default();
    let soc_raw = string_field(device, "soc")
        .or_else(|| string_field(device, "soc_model"))
        .unwrap_or_default();
    let gpu_raw = string_field(device, "gpu_renderer")
        .or_else(|| string_field(profile, "gpu_name"))
        .unwrap_or_default();
    let backend_raw = report.driver_backend();
    let driver_raw = string_field(device, "driver_name")
        .or_else(|| string_field(profile, "driver_info"))
        .or_else(|| string_field(profile, "driver_name"))
        .or_else(|| string_field(device, "driver_version"))
        .unwrap_or_default();

    let mut reasons: Vec<String> = Vec::new();
    let is_desktop = report.is_desktop();
    let platform = if is_desktop { "desktop" } else { "device" }.to_string();

    let app_version = match report.get("app_version") {
        Some(Value::String(text)) if !text.trim().is_empty() => one_line(text),
        Some(value) if !value.is_null() && !matches!(value, Value::String(_)) => {
            let text = one_line(&value_text(value));
            if text.is_empty() {
                push_unique(&mut reasons, "missing app_version".to_string());
                "missing".to_string()
            } else {
                text
            }
        }
        _ => {
            push_unique(&mut reasons, "missing app_version".to_string());
            "missing".to_string()
        }
    };
    let commit = match report.get("commit") {
        Some(Value::String(text)) if !text.trim().is_empty() => one_line(text),
        Some(Value::Null) | None => {
            push_unique(&mut reasons, "no commit".to_string());
            "no commit".to_string()
        }
        Some(Value::String(_)) => {
            push_unique(&mut reasons, "no commit".to_string());
            "no commit".to_string()
        }
        Some(other) => {
            let text = one_line(&value_text(other));
            if text.is_empty() {
                push_unique(&mut reasons, "no commit".to_string());
                "no commit".to_string()
            } else {
                push_unique(&mut reasons, "invalid commit".to_string());
                one_line(&format!("{text} (invalid)"))
            }
        }
    };

    let fingerprint_fields = [
        "ram_total_mb",
        "memory_class_mb",
        "thermal_status_start",
        "charging",
    ];
    let missing_fingerprint: Vec<&str> = fingerprint_fields
        .iter()
        .copied()
        .filter(|field| non_null_field(device, field).is_none())
        .collect();
    if !missing_fingerprint.is_empty() {
        push_unique(
            &mut reasons,
            format!("missing fingerprint: {}", missing_fingerprint.join(", ")),
        );
    }

    let ram_value = non_null_field(device, "ram_total_mb");
    let ram_cell = ram_value
        .map(value_text)
        .map(|text| one_line(&text))
        .unwrap_or_else(|| "missing".to_string());
    let ram_display = match ram_value {
        Some(_) => one_line(&format!("{ram_cell} MB")),
        None => "missing".to_string(),
    };
    let memory_value = non_null_field(device, "memory_class_mb");
    let (memory_cell, memory_display, headless) = match memory_value {
        None => ("missing".to_string(), "missing".to_string(), false),
        Some(value) if as_number(Some(value)).is_some_and(|number| number == -1.0) => {
            ("headless".to_string(), "headless".to_string(), true)
        }
        Some(value) => {
            let text = one_line(&value_text(value));
            (text.clone(), one_line(&format!("{text} MB")), false)
        }
    };
    let thermal_cell = non_null_field(device, "thermal_status_start")
        .map(|value| one_line(&value_text(value)))
        .unwrap_or_else(|| "missing".to_string());
    let charging_cell = non_null_field(device, "charging")
        .map(|value| one_line(&value_text(value)))
        .unwrap_or_else(|| "missing".to_string());

    let injected = report_injected(&report, state.as_ref());

    let mut label_parts = vec![platform.clone()];
    let mut vulkan_impl = String::new();
    if is_desktop {
        let raw_tag = report
            .get("vulkan_impl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        match raw_tag.as_deref() {
            Some(raw) if valid_desktop_tag(raw) => {
                let safe = one_line(raw);
                label_parts.push(format!("vulkan_impl={safe}"));
                vulkan_impl = safe;
            }
            Some(raw) => {
                let safe = one_line(raw);
                label_parts.push(format!("vulkan_impl={safe}"));
                vulkan_impl = safe;
                push_unique(
                    &mut reasons,
                    format!(
                        "unrecognized desktop vulkan_impl {}",
                        quote_str(&vulkan_impl)
                    ),
                );
            }
            None => {
                label_parts.push("vulkan_impl=missing".to_string());
                vulkan_impl = "missing".to_string();
                push_unique(&mut reasons, "missing desktop vulkan_impl".to_string());
            }
        }
        push_unique(
            &mut reasons,
            "desktop/software (correctness-only)".to_string(),
        );
    }
    if headless {
        label_parts.push("headless".to_string());
    }
    let simulated = report.has_simulated() || report.has_force_flags() || key.ends_with("-sim");
    if simulated {
        label_parts.push("simulated".to_string());
        push_unique(&mut reasons, "simulated-only".to_string());
    }
    if !injected.is_empty() {
        label_parts.push(format!("injected={}", one_line(&injected)));
        push_unique(&mut reasons, format!("injected={}", one_line(&injected)));
    }
    let labels = one_line(&label_parts.join(", "));

    let mut baseline: Option<Report> = None;
    let mut baseline_path: Option<std::path::PathBuf> = None;
    let (baseline_display, baseline_cell) = if is_desktop {
        (
            "none (desktop reports are correctness-only)".to_string(),
            "none (desktop)".to_string(),
        )
    } else if let Some(row) = certified
        .iter()
        .find(|row| row.device_key == key && model_matches(&row.model, &model_raw))
    {
        let candidate = baselines_dir.join(format!("{}.json", key));
        if candidate.is_file() {
            baseline = Some(Report::load(&candidate)?);
            baseline_path = Some(candidate);
            (
                format!("{}.json (certified model {})", key, one_line(&row.model)),
                format!("{}.json", key),
            )
        } else {
            (
                "none (no baseline for this device class)".to_string(),
                "none (no baseline for this device class)".to_string(),
            )
        }
    } else {
        (
            "none (no baseline for this device class)".to_string(),
            "none (no baseline for this device class)".to_string(),
        )
    };
    let mut state_diffs = Vec::new();
    let mut thermal_throttled = false;
    if let Some(path_for_baseline) = baseline_path.as_deref() {
        let baseline_state = load_state_sidecar(path_for_baseline)?;
        if state.is_some() && baseline_state.is_some() {
            state_diffs = compare_device_states(state.as_ref(), baseline_state.as_ref());
        }
        thermal_throttled = state_thermal_throttled(&[state.as_ref()]);
    }
    let options = JudgeOptions {
        state_diffs: state_diffs.clone(),
        thermal_throttled,
        injected: injected.clone(),
        single_run: false,
    };
    let mut warnings = WarningSink::new();
    let verdicts = judge_report(
        &report,
        scenarios,
        &known,
        baseline.as_ref(),
        &options,
        &mut warnings,
    );

    let mut present: HashSet<String> = HashSet::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut stale_versions: Vec<String> = Vec::new();
    let mut seen_unknown: HashSet<String> = HashSet::new();
    let mut seen_stale: HashSet<String> = HashSet::new();
    for row in report.results() {
        let sid = row.get("id").map(value_text).unwrap_or_default();
        present.insert(sid.clone());
        match scenarios.get(&sid) {
            None => {
                if seen_unknown.insert(sid.clone()) {
                    unknown.push(sid);
                }
            }
            Some(scenario) => {
                let version = row_version(row);
                if scenario.version != version {
                    let detail = format!("{}:{version}!={}", sid, scenario.version);
                    if seen_stale.insert(detail.clone()) {
                        stale_versions.push(detail);
                    }
                }
            }
        }
    }
    // newer than the build that wrote the report, and than its device's baseline (as in `judge_report`): not asked for
    let newer = |sid: &str| {
        !present.contains(sid)
            && scenarios.get(sid).is_some_and(|s| s.new)
            && baseline.as_ref().is_some_and(|b| {
                let has = |row: &&Value| row.get("id").map(value_text).as_deref() == Some(sid);
                !b.results().iter().any(|row| has(&row))
            })
    };
    let (new, asked): (Vec<&str>, Vec<&str>) = scenarios
        .iter()
        .map(|(sid, _)| sid)
        .partition(|sid| newer(sid));
    let missing: Vec<String> = asked
        .iter()
        .filter(|sid| !present.contains(**sid))
        .map(|sid| sid.to_string())
        .collect();
    let report_count = report.results().len();
    let registry_count = asked.len();
    let mut suite_details = Vec::new();
    if !missing.is_empty() {
        suite_details.push(format!("missing={}", summarize(&missing, 8)));
    }
    if !unknown.is_empty() {
        suite_details.push(format!("unknown={}", summarize(&unknown, 8)));
    }
    if !stale_versions.is_empty() {
        suite_details.push(format!("stale-version={}", summarize(&stale_versions, 8)));
    }
    // said, though no reason to call the suite stale: a build that has lost one of them looks the same
    let not_asked = if new.is_empty() {
        String::new()
    } else {
        let new: Vec<String> = new.iter().map(|sid| sid.to_string()).collect();
        format!(" | not asked, new: {}", summarize(&new, 8))
    };
    let suite_problem = !missing.is_empty()
        || !unknown.is_empty()
        || !stale_versions.is_empty()
        || report_count != registry_count;
    let suite_display = one_line(&if suite_details.is_empty() {
        format!("{report_count}/{registry_count} scenarios (match registry){not_asked}")
    } else {
        format!(
            "{report_count}/{registry_count} scenarios | {}{not_asked}",
            suite_details.join(" | ")
        )
    });
    if suite_problem {
        push_unique(&mut reasons, "stale suite".to_string());
    }
    if report.results().iter().any(row_is_legacy) {
        push_unique(&mut reasons, "legacy report (no metrics)".to_string());
    }

    let counts_line = one_line(&format_counts(&verdicts, VERDICTS));
    let verdict_counts: Vec<(String, usize)> = VERDICTS
        .iter()
        .map(|name| ((*name).to_string(), verdict_count(&verdicts, name)))
        .collect();
    let non_pass: Vec<String> = verdicts
        .iter()
        .filter(|row| row.verdict != "PASS")
        .take(50)
        .map(|row| format!("{} {}: {}", row.verdict, row.id, row.reason))
        .collect();
    let non_pass_total = verdicts.iter().filter(|row| row.verdict != "PASS").count();
    let mut non_pass_lines = non_pass;
    if non_pass_total > non_pass_lines.len() {
        non_pass_lines.push(format!(
            "... and {} more non-PASS scenario(s)",
            non_pass_total - non_pass_lines.len()
        ));
    }

    let failing = verdicts
        .iter()
        .any(|row| matches!(row.verdict.as_str(), "NEW-FAIL" | "NEW-SKIP" | "REGRESSION"));
    let failure_counts: Vec<String> = ["NEW-FAIL", "NEW-SKIP", "REGRESSION", "REGRESSION?"]
        .iter()
        .filter_map(|name| {
            let count = verdict_count(&verdicts, name);
            (count > 0).then(|| format!("{name}={count}"))
        })
        .collect();
    if !failure_counts.is_empty() {
        push_unique(
            &mut reasons,
            format!("new failures: {}", failure_counts.join(", ")),
        );
    }
    let exit_code = if failing { 1 } else { 0 };
    let overall = if reasons.is_empty() {
        "OK".to_string()
    } else {
        "ATTENTION".to_string()
    };
    let overall_line = one_line(&if reasons.is_empty() {
        "overall: OK".to_string()
    } else {
        format!("overall: ATTENTION ({})", reasons.join(", "))
    });

    let model_display = display_or_missing(Some(model_raw.clone()));
    let soc_display = display_or_missing(Some(soc_raw.clone()));
    let gpu_display = display_or_missing(Some(gpu_raw.clone()));
    let backend_display = display_or_missing(Some(backend_raw.clone()));
    let driver_display = display_or_missing(Some(driver_raw.clone()));
    let markdown = vec![
        model_display.clone(),
        markdown_so_cell(&soc_raw, device),
        markdown_gpu_driver_cell(&gpu_raw, &backend_raw, &driver_raw),
        one_line(&format!("{} ({})", app_version, commit)),
        markdown_result_cell(&verdicts),
        markdown_bcn_memory_cell(&report, device, profile),
        markdown_perf_cell(&report),
        markdown_mem_cell(&report),
        markdown_fg_cell(&report),
    ];

    let row = ValidRow {
        label: one_line(label),
        model: model_display,
        soc: soc_display,
        gpu: gpu_display,
        backend: backend_display,
        driver: driver_display,
        ram_cell,
        ram_display,
        memory_cell,
        memory_display,
        thermal_cell,
        charging_cell,
        app_version,
        commit,
        platform,
        simulated,
        injected: one_line(&injected),
        vulkan_impl,
        labels,
        suite_display,
        scenarios_count: report_count,
        registry_count,
        missing,
        unknown,
        stale_versions,
        baseline_cell,
        baseline_display,
        counts_line,
        verdict_counts,
        non_pass: non_pass_lines,
        markdown,
        overall,
        overall_line,
        exit_code,
    };
    Ok(Row::Valid(Box::new(row)))
}

pub fn validate_inputs(
    scenarios_path: &Path,
    known_dir: &Path,
    certified_path: &Path,
    baselines_dir: &Path,
    reports: &[String],
    labels: &[String],
    format: OutputFormat,
) -> Result<(String, i32), InputError> {
    validate_inputs_with_failures(
        scenarios_path,
        known_dir,
        certified_path,
        baselines_dir,
        reports,
        labels,
        &[],
        &[],
        format,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn validate_inputs_with_failures(
    scenarios_path: &Path,
    known_dir: &Path,
    certified_path: &Path,
    baselines_dir: &Path,
    reports: &[String],
    labels: &[String],
    invalid_labels: &[String],
    invalid_reasons: &[String],
    format: OutputFormat,
) -> Result<(String, i32), InputError> {
    if reports.is_empty() && invalid_labels.is_empty() {
        return Err(InputError::new("missing required argument: report"));
    }
    if !labels.is_empty() && labels.len() != reports.len() {
        return Err(InputError::new(format!(
            "expected {} --label value(s), got {}",
            reports.len(),
            labels.len()
        )));
    }
    if invalid_labels.len() != invalid_reasons.len() {
        return Err(InputError::new(format!(
            "expected {} --invalid-reason value(s), got {}",
            invalid_labels.len(),
            invalid_reasons.len()
        )));
    }
    let scenarios = load_scenarios(scenarios_path)?;
    if scenarios.is_empty() {
        return Err(InputError::new(format!(
            "scenarios {}: no scenarios defined",
            display_path(scenarios_path)
        )));
    }
    if !known_dir.is_dir() {
        return Err(InputError::new(format!(
            "known path is not a directory: {}",
            display_path(known_dir)
        )));
    }
    let certified = load_certified(certified_path)?;
    let mut rows: Vec<Row> = Vec::with_capacity(reports.len() + invalid_labels.len());
    for (index, report_path) in reports.iter().enumerate() {
        let label = labels
            .get(index)
            .cloned()
            .unwrap_or_else(|| default_label(report_path));
        let row = check_report(
            &label,
            Path::new(report_path),
            &scenarios,
            known_dir,
            &certified,
            baselines_dir,
        )?;
        rows.push(row);
    }
    for (label, reason) in invalid_labels.iter().zip(invalid_reasons.iter()) {
        rows.push(Row::invalid(label, reason.clone()));
    }
    let any_invalid = rows.iter().any(|row| matches!(row, Row::Invalid { .. }));
    let any_failure = rows.iter().any(|row| match row {
        Row::Valid(row) => row.exit_code == 1,
        Row::Invalid { .. } => false,
    });
    let exit_code = if any_invalid {
        2
    } else if any_failure {
        1
    } else {
        0
    };
    let output = match format {
        OutputFormat::Text => {
            let blocks = rows.iter().map(Row::text).collect::<Vec<_>>().join("\n");
            fenced_text(&blocks)
        }
        OutputFormat::Tsv => {
            let mut lines = Vec::new();
            lines.push(TSV_COLUMNS.join("\t"));
            for row in &rows {
                let cells: Vec<String> = row.cells().iter().map(|cell| one_line(cell)).collect();
                lines.push(cells.join("\t"));
            }
            format!("{}\n", lines.join("\n"))
        }
        OutputFormat::Markdown => {
            let mut lines = Vec::new();
            lines.push(format!("| {} |", MD_COLUMNS.join(" | ")));
            lines.push(MD_SEPARATOR.to_string());
            for row in &rows {
                let cells: Vec<String> = row
                    .markdown_cells()
                    .iter()
                    .map(|cell| escape_markdown(cell))
                    .collect();
                lines.push(format!("| {} |", cells.join(" | ")));
            }
            format!("{}\n", lines.join("\n"))
        }
    };
    Ok((output, exit_code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_match_accepts_shared_suffixes() {
        assert!(model_matches(
            "Retroid Pocket 6",
            "Moorechip Retroid Pocket 6"
        ));
        assert!(model_matches("Google Pixel 10", "Google Pixel 10"));
        assert!(!model_matches("Anbernic RG406V", "Xiaomi 2412DPC0AG"));
        assert!(!model_matches("", "Google Pixel 10"));
        assert!(!model_matches("Retroid Pocket 6", "6"));
        assert!(!model_matches("Google Pixel 10", "10"));
        assert!(model_matches("Anbernic RG406V", "RG406V"));
    }

    #[test]
    fn desktop_tags_are_capped_to_known_shapes() {
        assert!(valid_desktop_tag("software:llvmpipe"));
        assert!(valid_desktop_tag("translation:moltenvk"));
        assert!(!valid_desktop_tag("software:"));
        assert!(!valid_desktop_tag("translation:other"));
        assert!(!valid_desktop_tag("native"));
    }

    #[test]
    fn safe_keys_reject_separators_and_drive_letters() {
        assert!(safe_device_key("powervr-sim"));
        assert!(!safe_device_key(".."));
        assert!(!safe_device_key("../x"));
        assert!(!safe_device_key("C:evil"));
        assert!(!safe_device_key("a/b"));
    }

    #[test]
    fn one_line_flattens_control_and_format_characters() {
        assert_eq!(one_line("a\nb\tc\rd"), "a b c d");
        assert_eq!(one_line("r\u{202e}.json"), "r.json");
        assert_eq!(one_line("a\u{200b}\u{feff}b"), "ab");
    }
}
