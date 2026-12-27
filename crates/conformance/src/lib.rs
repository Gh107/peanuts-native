// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Conformance judge: report model, scenarios.toml budgets and tracked rules,
// known-failure TSV parsing, device state sidecars, verdicts and the repeat
// combiner (median + spread), used by scripts/testlab.py.

pub mod combine;
pub mod error;
pub mod judge;
pub mod known;
pub mod paths;
pub mod report;
pub mod scenarios;
pub mod state;
pub mod validate_report;
pub mod value;
pub mod warnings;

pub use combine::{combine_reports, format_report_json, judge_repeated_reports, spread_lines_for};
pub use error::InputError;
pub use judge::{
    ACTIONABLE, JudgeOptions, PASS_STATUSES, VERDICTS, VerdictRow, baseline_spread_warnings,
    env_mismatch, exit_code, format_json, format_text, gate_state_diffs, injected_tag,
    injected_tags, judge_budgets, judge_report, judge_status, judge_tracked, known_entry_for_row,
    known_tag, row_is_legacy,
};
pub use known::{KnownEntries, KnownEntry, load_known, parse_known_file};
pub use paths::{
    default_known_dir, default_scenarios_path, is_device_baseline_path, repo_root,
    resolve_output_path,
};
pub use report::{
    REPORT_SCHEMA, Report, device_key, driver_backend, load_report, report_device_key,
    report_has_force_flags, report_has_simulated,
};
pub use scenarios::{
    DEFAULT_SPREAD_CAP_PCT, Rule, SCENARIOS_SCHEMA, Scenario, Scenarios, load_scenarios,
    valid_env_key, valid_env_value,
};
pub use state::{
    STATE_SCHEMA, compare_device_states, format_state_warn, load_state_sidecar, report_injected,
    state_injected, state_path_for, state_thermal_throttled, write_state_sidecar,
};
pub use warnings::WarningSink;
