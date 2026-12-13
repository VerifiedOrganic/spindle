#!/usr/bin/env python3
"""Compare deterministic continuity reports produced by the same evaluator."""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import hashlib
import json
from pathlib import Path
import re

from continuity_scoring import _location


VERSION = 1
CORPORA = {
    "baseline": (),
    "held-out": ("continuity_held_out.py",),
    "held-out-2": ("continuity_held_out_2.py",),
    "held-out-3": ("continuity_held_out_3.py",),
    "held-out-4": (
        "continuity_held_out_4.py",
        "continuity_held_out_4_ground_truth.py",
        "continuity_held_out_4_errata.json",
    ),
}
SEVERITIES = ("error", "warning", "info")
OPAQUE_ID = re.compile(r":[0-9A-HJKMNP-TV-Z]{26}\b")
SHA256 = re.compile(r"[0-9a-f]{64}")
SPAN_FIELDS = ("scene_sha256", "start_byte", "end_byte")


def _require(ok, reason):
    if not ok:
        raise ValueError(reason)


def _digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def _hash_file(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        while chunk := stream.read(64 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def _source_fingerprint(files):
    root = Path(__file__).resolve().parent
    return _digest({name: _hash_file(root / name) for name in files})


def _stable_message(value):
    return OPAQUE_ID.sub(":ID", value)


def _plant_evidence(plant_id, message):
    return {"id": _digest([plant_id, message]), "message": message}


def _control_observation(manuscript, issue, span):
    observation = {
        "manuscript": manuscript,
        "check_type": issue["check_type"],
        "message": _stable_message(issue["message"]),
        "entity_ids": [_stable_message(entity) for entity in issue["entity_ids"]],
    }
    if span:
        observation["span"] = {field: span[field] for field in SPAN_FIELDS}
    return observation


def _comparison_observations(report):
    fixtures = {}
    plants = []
    controls = []
    manuscripts = report["manuscripts"]
    errata = report.get("errata", {})
    _require(isinstance(manuscripts, list) and isinstance(errata, dict), "invalid raw report")
    for manuscript in manuscripts:
        _require(isinstance(manuscript, dict), "invalid manuscript in raw report")
        name = manuscript.get("manuscript_id") or manuscript["name"]
        rows = manuscript["contradictions"]
        _require(name not in fixtures, "duplicate manuscript in raw report")
        fixtures[name] = {"chapters": manuscript["chapters"], "plants": len(rows)}
        for row in rows:
            plant_id = row["contradiction_id"]
            messages = sorted({_stable_message(message) for message in row["matched_messages"]})
            plants.append({
                "id": plant_id,
                "manuscript": name,
                "chapter": row["chapter_number"],
                "type": row["contradiction_type"],
                "variant": row.get("variant"),
                "description": row.get("description"),
                "localized": row["detected"],
                "matched_check_types": row["matched_check_types"],
                "evidence": [_plant_evidence(plant_id, message) for message in messages],
            })
        for issue in manuscript["control_issues"]:
            _require(isinstance(issue, dict), "invalid control in raw report")
            observation = _control_observation(name, issue, issue.get("evidence"))
            controls.append({"id": _digest(observation), **observation, "severity": issue["severity"]})
    return {
        "excluded_plant_ids": errata.get("excluded_plant_ids", []),
        "fixture_counts": fixtures,
        "plants": sorted(plants, key=lambda row: row["id"]),
        "control_findings": sorted(controls, key=lambda row: (row["id"], row["severity"])),
    }


def comparison_evidence(report, corpus, binary):
    """Stamp a run with its sources and the plant and control observations."""
    observations = _comparison_observations(report)
    corpus_files = ("continuity_recall.py", *CORPORA[corpus])
    return {
        "version": VERSION,
        "corpus": corpus,
        "scorer_version": report["scorer_version"],
        # The runner modules interleave fixture builders and scoring. Include
        # their entire source in both fingerprints, so uncertain edits invalidate
        # an earlier comparison instead of silently comparing different rules.
        "scorer_sha256": _source_fingerprint((*corpus_files, "continuity_scoring.py", "compare_continuity.py")),
        "corpus_sha256": _source_fingerprint(corpus_files),
        "binary_sha256": _hash_file(binary),
        **observations,
    }


def _consistent_position(issue, chapter):
    # The deterministic corpora plant in book 1, scene 1. Some reports retain
    # only diagnostic text, so an absent position or opaque scene reference
    # relies on the producer's structured scene match.
    location = _location(issue)
    return (location is not None and location.get("book_number", 1) == 1
            and location.get("chapter_number", chapter) == chapter
            and location.get("scene_order", 1) == 1)


def _validate_raw_issues(manuscript):
    by_message = defaultdict(list)
    for issue in manuscript["issues"]:
        _require(isinstance(issue, dict), "invalid raw issue")
        references = issue.get("entity_ids", [])
        _require(isinstance(references, list) and all(isinstance(ref, str) for ref in references),
                 "invalid raw issue references")
        if issue["severity"] in ("warning", "error"):
            by_message[issue["message"]].append(issue)
    for row in manuscript["contradictions"]:
        checks = set(row["matched_check_types"])
        supported = set()
        reason = f"{row['contradiction_id']} has inconsistent raw issue evidence"
        for message in row["matched_messages"]:
            compatible = {issue["check_type"] for issue in by_message[message]
                          if issue["check_type"] in checks
                          and _consistent_position(issue, row["chapter_number"])}
            _require(compatible, reason)
            supported.update(compatible)
        _require(supported == checks, reason)


def _validate_raw_report(document, evidence):
    _require(document["scorer_version"] == evidence["scorer_version"], "scorer_version differs from raw report")
    raw = _comparison_observations(document)
    stamped = {
        **evidence,
        "plants": sorted(evidence["plants"], key=lambda row: row["id"]),
        "control_findings": sorted(evidence["control_findings"], key=lambda row: (row["id"], row["severity"])),
    }
    for field, value in raw.items():
        _require(_digest(stamped[field]) == _digest(value), f"{field} differs from raw report")
    for manuscript in document["manuscripts"]:
        if "issues" in manuscript:
            _validate_raw_issues(manuscript)


def _validate_control(row, counts):
    _require(row["manuscript"] in counts
             and all(isinstance(row[field], str) and row[field] for field in ("id", "check_type", "message"))
             and row["severity"] in SEVERITIES and isinstance(row["entity_ids"], list)
             and all(isinstance(entity, str) and entity for entity in row["entity_ids"]),
             "incomplete control finding")
    span = row.get("span")
    if span is not None:
        start, end = span["start_byte"], span["end_byte"]
        _require(SHA256.fullmatch(span["scene_sha256"])
                 and type(start) is int and type(end) is int and 0 <= start < end,
                 "invalid control span")
    observation = _control_observation(row["manuscript"], row, span)
    _require(row == {"id": _digest(observation), **observation, "severity": row["severity"]},
             "invalid control identity")


def _read_report(path, corpus):
    document = json.loads(path.read_text(encoding="utf-8"))
    evidence = document["comparison_evidence"]
    _require(type(evidence["version"]) is int and evidence["version"] == VERSION
             and evidence["corpus"] == corpus,
             "unexpected evidence version or corpus")
    _require(evidence["scorer_version"] == "localized-v2", "localized scorer required")
    for field in ("scorer_sha256", "corpus_sha256", "binary_sha256"):
        _require(SHA256.fullmatch(evidence[field]), f"missing or invalid {field}")

    counts = evidence["fixture_counts"]
    _require(isinstance(counts, dict) and counts and all(
        isinstance(name, str) and name and all(
            type(count[field]) is int and count[field] > 0 for field in ("chapters", "plants")
        ) for name, count in counts.items()
    ), "missing or invalid fixture counts")
    excluded = evidence["excluded_plant_ids"]
    _require(isinstance(excluded, list) and excluded == sorted(set(excluded))
             and all(isinstance(value, str) and value for value in excluded),
             "invalid excluded plant IDs")
    plants = evidence["plants"]
    controls = evidence["control_findings"]
    _require(isinstance(plants, list) and plants and isinstance(controls, list),
             "missing plant or control observations")
    by_manuscript = Counter()
    seen = set()
    for row in plants:
        plant_id = row["id"]
        _require(isinstance(plant_id, str) and plant_id and plant_id not in seen
                 and plant_id not in excluded, "missing, duplicate or excluded plant ID")
        seen.add(plant_id)
        _require(isinstance(row["type"], str) and row["type"], f"{plant_id} has no type")
        by_manuscript[row["manuscript"]] += 1
        chapters = counts[row["manuscript"]]["chapters"]
        _require(type(chapters) is int and type(row["chapter"]) is int
                 and 1 <= row["chapter"] <= chapters, f"{plant_id} has invalid chapter")
        checks, matches = row["matched_check_types"], row["evidence"]
        _require(type(row["localized"]) is bool and isinstance(checks, list)
                 and isinstance(matches, list) and row["localized"] == bool(checks) == bool(matches)
                 and all(isinstance(check, str) and check for check in checks)
                 and all(isinstance(match["id"], str) and match["id"]
                         and isinstance(match["message"], str) and match["message"] for match in matches),
                 f"{plant_id} has inconsistent localized evidence")
        for match in matches:
            message = match["message"]
            _require(match == _plant_evidence(plant_id, _stable_message(message)),
                     f"{plant_id} has invalid evidence identity")
            _require(_consistent_position(match, row["chapter"]),
                     f"{plant_id} has contradictory evidence position")
    _require(dict(by_manuscript) == {name: count["plants"] for name, count in counts.items()},
             "plant count differs from fixture counts")
    for row in controls:
        _validate_control(row, counts)
    if "manuscripts" in document:
        _validate_raw_report(document, evidence)
    return evidence


def _summarize_controls(rows):
    counts = defaultdict(Counter)
    for row in rows:
        counts[row["id"]][row["severity"]] += 1
    return counts


def _severity_counts(counts):
    return {severity: counts.get(severity, 0) for severity in SEVERITIES}


def _control_comparison(before, after):
    baseline = _summarize_controls(before)
    candidate = _summarize_controls(after)
    observations = {row["id"]: row for row in (*before, *after)}
    changes = []
    blocking = []
    for identity in sorted(baseline.keys() | candidate.keys()):
        previous = _severity_counts(baseline.get(identity, {}))
        current = _severity_counts(candidate.get(identity, {}))
        if previous != current:
            observation = dict(observations[identity])
            observation.pop("severity")
            changes.append({**observation, "before": previous, "after": current})
        # An extra blocking instance or a warning promoted to error is regression.
        if current["error"] > previous["error"] or (
            current["warning"] + current["error"] > previous["warning"] + previous["error"]
        ):
            blocking.append(identity)
    return {
        "baseline": _severity_counts(Counter(row["severity"] for row in before)),
        "candidate": _severity_counts(Counter(row["severity"] for row in after)),
        "changes": changes,
    }, blocking


def _compare(before, after):
    for field in ("scorer_version", "scorer_sha256", "corpus_sha256", "excluded_plant_ids", "fixture_counts"):
        _require(before[field] == after[field], f"{field} differs")
    baseline = {row["id"]: row for row in before["plants"]}
    candidate = {row["id"]: row for row in after["plants"]}
    _require(baseline.keys() == candidate.keys(), "stable plant IDs differ")
    plants = []
    per_type = defaultdict(lambda: {"plants": 0, "baseline_hits": 0, "candidate_hits": 0})
    lost = []
    gained = []
    for plant_id in sorted(baseline):
        a, b = baseline[plant_id], candidate[plant_id]
        label_fields = ("manuscript", "chapter", "type", "variant", "description")
        label = {field: a.get(field) for field in label_fields}
        _require(all(value == b.get(field) for field, value in label.items()),
                 f"{plant_id} has different ground truth")
        slot = per_type[a["type"]]
        slot["plants"] += 1
        slot["baseline_hits"] += int(a["localized"])
        slot["candidate_hits"] += int(b["localized"])
        if a["localized"] and not b["localized"]:
            lost.append(plant_id)
        if b["localized"] and not a["localized"]:
            gained.append(plant_id)
        decision_fields = ("localized", "matched_check_types", "evidence")
        plants.append({
            "id": plant_id, **label,
            "before": {field: a[field] for field in decision_fields},
            "after": {field: b[field] for field in decision_fields},
        })
    for slot in per_type.values():
        slot["baseline_misses"] = slot["plants"] - slot["baseline_hits"]
        slot["candidate_misses"] = slot["plants"] - slot["candidate_hits"]
    controls, blocking = _control_comparison(before["control_findings"], after["control_findings"])
    return {
        "scorer_version": after["scorer_version"],
        "scorer_sha256": after["scorer_sha256"],
        "corpus_sha256": after["corpus_sha256"],
        "baseline_binary_sha256": before["binary_sha256"],
        "candidate_binary_sha256": after["binary_sha256"],
        "fixture_counts": after["fixture_counts"],
        "excluded_plant_ids": after["excluded_plant_ids"],
        "per_type": dict(per_type),
        "plants": plants,
        "lost_localized_hits": lost,
        "gained_localized_hits": gained,
        "controls": controls,
        "new_blocking_controls": blocking,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()

    report = {"version": VERSION, "corpora": {}, "errors": []}
    for corpus in CORPORA:
        filename = f"{corpus}.json"
        try:
            before = _read_report(args.baseline / filename, corpus)
            after = _read_report(args.candidate / filename, corpus)
            report["corpora"][corpus] = _compare(before, after)
        except (OSError, KeyError, TypeError, ValueError) as error:
            report["errors"].append({"corpus": corpus, "reason": str(error)})
    report["passed"] = not report["errors"] and not any(
        diff["lost_localized_hits"] or diff["new_blocking_controls"]
        for diff in report["corpora"].values()
    )
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
