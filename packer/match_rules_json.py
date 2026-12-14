#!/usr/bin/env python3
"""The function-matched cuts of a MATCH_CUTS table as JSON, for the Rust rewriter (crates/rewriter nso_match.rs): {module name: [rule, ...]}, each rule
as nso_match.py takes it ({name, size, fingerprints, cuts: [[offset in the function, old hex, new hex, reason], ...]} or {name, functions: [...]}).
Without arguments: sdk_patches.py's SDK-wide rules. sdk_patches.py stays the one place the rules are written; this only serializes them.
  python3 packer/match_rules_json.py > <work dir>/sdk_match.json"""
import json, os, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import sdk_patches   # noqa: E402

json.dump(sdk_patches.MATCH_CUTS, sys.stdout, indent=1, ensure_ascii=False)
sys.stdout.write('\n')
