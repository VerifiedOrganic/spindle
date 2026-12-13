"""Regression witnesses for the offline comparator CLI."""

from copy import deepcopy
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

from compare_continuity import comparison_evidence


CORPORA = ("baseline", "held-out", "held-out-2", "held-out-3", "held-out-4")
CLI = Path(__file__).with_name("compare_continuity.py")


def digest(value):
    return sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def finding(plant_id, message):
    return {"id": digest([plant_id, message]), "message": message}


PAIRED_ROW = {
    "id": "draft.test.subject-1",
    "manuscript": "draft",
    "chapter": 2,
    "type": "secret_leak",
    "localized": True,
    "matched_check_types": ["secret_leak"],
    "evidence": [finding("draft.test.subject-1", "chapter 2: a sealed phrase was spoken")],
}
CONTROL_OBSERVATION = {
    "manuscript": "draft",
    "check_type": "chronology",
    "message": "a dated scene appears here",
    "entity_ids": ["scene:ID"],
    "span": {"scene_sha256": "a" * 64, "start_byte": 1, "end_byte": 20},
}
CONTROL = {"id": digest(CONTROL_OBSERVATION), **CONTROL_OBSERVATION, "severity": "info"}


class ComparisonEvidenceTests(unittest.TestCase):
    def test_hashes_all_binary_bytes(self):
        report = {
            "scorer_version": "localized-v2",
            "manuscripts": [{
                "name": "draft",
                "chapters": 1,
                "contradictions": [{
                    "contradiction_id": "draft.test.subject-1",
                    "chapter_number": 1,
                    "contradiction_type": "secret_leak",
                    "detected": False,
                    "matched_check_types": [],
                    "matched_messages": [],
                }],
                "control_issues": [],
            }],
        }
        cases = (
            (b"", "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
            (b"\x00\x80\xff\r\n\x01\x10", "65f218d649344e4b312604e995b8298b0b333229a35a78cf970841ffd1ec8ecd"),
            (b"\x00\x80\xff\r\n" * 40_000 + b"\x10\x00\x01",
             "f517f257afc75d2f50852ca1a826da9bf6b96348320fec169d6ed1d734b725f4"),
        )
        with TemporaryDirectory() as directory:
            binary = Path(directory) / "test.bin"
            for data, expected in cases:
                with self.subTest(size=len(data)):
                    binary.write_bytes(data)
                    self.assertEqual(comparison_evidence(report, "baseline", binary)["binary_sha256"], expected)


class CompareContinuityTests(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        work = Path(directory.name)
        self.baseline = work / "baseline"
        self.candidate = work / "candidate"
        self.report = work / "report.json"
        for out in (self.baseline, self.candidate):
            out.mkdir()
            for corpus in CORPORA:
                evidence = {
                    "version": 1,
                    "corpus": corpus,
                    "scorer_version": "localized-v2",
                    "scorer_sha256": "a" * 64,
                    "corpus_sha256": "b" * 64,
                    "binary_sha256": ("c" if out == self.baseline else "d") * 64,
                    "excluded_plant_ids": [],
                    "fixture_counts": {"draft": {"chapters": 2, "plants": 1}},
                    "plants": [deepcopy(PAIRED_ROW)],
                    "control_findings": [deepcopy(CONTROL)],
                }
                (out / f"{corpus}.json").write_text(json.dumps({"comparison_evidence": evidence}))
        self.case = json.loads((self.baseline / "held-out-2.json").read_text())

    def mutate(self, edit):
        document = json.loads((self.candidate / "held-out-2.json").read_text())
        edit(document["comparison_evidence"])
        self.write_case(self.candidate, document)

    def write_case(self, side, document):
        path = side / "held-out-2.json"
        path.write_text(json.dumps(document))

    def full_case(self):
        document = deepcopy(self.case)
        document.update(scorer_version="localized-v2", manuscripts=[{
            "name": "draft",
            "chapters": 2,
            "contradictions": [{
                "contradiction_id": PAIRED_ROW["id"],
                "contradiction_type": PAIRED_ROW["type"],
                "chapter_number": PAIRED_ROW["chapter"],
                "detected": True,
                "matched_check_types": PAIRED_ROW["matched_check_types"],
                "matched_messages": [PAIRED_ROW["evidence"][0]["message"]],
            }],
            "control_issues": [{
                "check_type": CONTROL["check_type"],
                "severity": CONTROL["severity"],
                "message": CONTROL["message"],
                "entity_ids": ["scene:" + "0" * 26],
                "evidence": deepcopy(CONTROL["span"]),
            }],
        }])
        document["comparison_evidence"]["plants"][0].update(variant=None, description=None)
        return document

    def replace_message(self, document, message, *, raw_message=None):
        row = document["comparison_evidence"]["plants"][0]
        row["evidence"] = [finding(row["id"], message)]
        if raw_message is not None:
            document["manuscripts"][0]["contradictions"][0]["matched_messages"] = [raw_message]

    def assert_rejected_evidence(self, reason):
        report = self.run_cli(False)
        errors = report["errors"]
        self.assertEqual([error["corpus"] for error in errors], ["held-out-2"])
        self.assertIn(reason, errors[0]["reason"])

    def run_cli(self, succeeds):
        self.report.unlink(missing_ok=True)
        result = subprocess.run(
            [sys.executable, str(CLI), "--baseline", str(self.baseline),
             "--candidate", str(self.candidate), "--report", str(self.report)],
            capture_output=True, text=True, check=False,
        )
        self.assertTrue(self.report.exists(), result.stderr)
        report = json.loads(self.report.read_text())
        self.assertEqual(result.returncode == 0, succeeds, (result.stderr, report))
        self.assertEqual(report["passed"], succeeds)
        return report

    def test_reports_stable_case_evidence_and_control_severity(self):
        report = self.run_cli(True)
        change = report["corpora"]["held-out-2"]
        plant, = change["plants"]
        self.assertEqual(plant["id"], PAIRED_ROW["id"])
        self.assertEqual(plant["before"]["evidence"], PAIRED_ROW["evidence"])
        self.assertEqual(plant["after"]["evidence"], PAIRED_ROW["evidence"])
        self.assertEqual(change["controls"]["candidate"], {"error": 0, "warning": 0, "info": 1})

    def test_rejects_wrong_explicit_position_with_canonical_identity(self):
        for prefix in ("book 1 chapter 1 scene 1:", "book 2 chapter 2 scene 1:",
                       "book 1 chapter 2 scene 2:", "Scene (chapter 1, scene 1):", "chapter 0:"):
            message = f"{prefix} a sealed phrase was spoken"
            for form in ("stamped-only", "full-stamp-edited", "full-both-edited"):
                with self.subTest(prefix=prefix, form=form):
                    baseline = deepcopy(self.case) if form == "stamped-only" else self.full_case()
                    self.write_case(self.baseline, baseline)
                    candidate = deepcopy(baseline)
                    raw_message = message if form == "full-both-edited" else None
                    self.replace_message(candidate, message, raw_message=raw_message)
                    self.write_case(self.candidate, candidate)
                    self.assert_rejected_evidence("position")

    def test_accepts_matching_opaque_and_unlocated_messages(self):
        baseline = self.full_case()
        self.write_case(self.baseline, baseline)
        for message, raw_message in (
            ("book 1 chapter 2 scene 1: a sealed phrase was spoken", None),
            ("Scene (chapter 2, scene 1): a sealed phrase was spoken", None),
            ("scene:ID: a sealed phrase was spoken", "scene:" + "0" * 26 + ": a sealed phrase was spoken"),
            ("A sealed phrase was spoken after an exchange about chapter 1", None),
        ):
            with self.subTest(message=message):
                candidate = deepcopy(baseline)
                self.replace_message(candidate, message, raw_message=raw_message or message)
                self.write_case(self.candidate, candidate)
                plant, = self.run_cli(True)["corpora"]["held-out-2"]["plants"]
                self.assertEqual(plant["after"]["evidence"], [finding(PAIRED_ROW["id"], message)])

    def test_rejects_stale_plant_identity_and_raw_stamp_disagreement(self):
        baseline = self.full_case()
        self.write_case(self.baseline, baseline)
        message = "chapter 2: an unrelated phrase was spoken"
        for field in ("stale identity", "raw message", "stamped message", "raw control", "raw label"):
            with self.subTest(field=field):
                candidate = deepcopy(baseline)
                manuscript = candidate["manuscripts"][0]
                contradiction = manuscript["contradictions"][0]
                if field == "stale identity":
                    candidate["comparison_evidence"]["plants"][0]["evidence"][0]["message"] = message
                    contradiction["matched_messages"] = [message]
                elif field == "raw message":
                    contradiction["matched_messages"] = [message]
                elif field == "stamped message":
                    self.replace_message(candidate, message)
                elif field == "raw control":
                    manuscript["control_issues"][0]["message"] = message
                else:
                    contradiction["description"] = "substituted label"
                self.write_case(self.candidate, candidate)
                self.assert_rejected_evidence("identity" if field == "stale identity" else "raw report")

    def test_uses_the_operative_chronology_scene_when_raw_issues_are_present(self):
        baseline = self.full_case()
        message = "scene:rewind: an earlier day follows a later one"
        self.replace_message(baseline, message, raw_message=message)
        raw = baseline["manuscripts"][0]
        raw["contradictions"][0].update(contradiction_type="timeline_chronology_rewind",
                                       matched_check_types=["chronology"])
        plant = baseline["comparison_evidence"]["plants"][0]
        plant.update(type="timeline_chronology_rewind", matched_check_types=["chronology"])
        raw["issues"] = [{"check_type": "chronology", "severity": "warning", "message": message,
                          "entity_ids": ["scene:predecessor", "scene:rewind"],
                          "position": {"book_number": 1, "chapter_number": 2, "scene_order": 1}}]
        self.write_case(self.baseline, baseline)
        self.write_case(self.candidate, baseline)
        self.run_cli(True)

        for edit in (
            lambda issue: issue["entity_ids"].reverse(),
            lambda issue: issue["position"].update(chapter_number=1),
            lambda issue: issue["position"].update(scene_order=2),
            lambda issue: issue.update(message="scene:rewind: a different observation"),
            lambda issue: issue.update(entity_ids=[None]),
        ):
            with self.subTest(edit=edit):
                candidate = deepcopy(baseline)
                edit(candidate["manuscripts"][0]["issues"][0])
                self.write_case(self.candidate, candidate)
                self.assert_rejected_evidence("raw issue")

    def test_rejects_stale_control_identity_and_reports_a_genuine_replacement(self):
        baseline = self.full_case()
        baseline["comparison_evidence"]["control_findings"][0]["severity"] = "warning"
        baseline["manuscripts"][0]["control_issues"][0]["severity"] = "warning"
        self.write_case(self.baseline, baseline)
        for field, value in (("message", "chapter 1: a different warning"), ("check_type", "secret_leak"),
                             ("entity_ids", ["character:other"]), ("span", {**CONTROL["span"], "end_byte": 21})):
            with self.subTest(field=field):
                candidate = deepcopy(baseline)
                control = candidate["comparison_evidence"]["control_findings"][0]
                control[field] = value
                candidate["manuscripts"][0]["control_issues"][0]["evidence" if field == "span" else field] = value
                self.write_case(self.candidate, candidate)
                self.assert_rejected_evidence("control identity")

                control["id"] = digest({key: item for key, item in control.items() if key not in ("id", "severity")})
                self.write_case(self.candidate, candidate)
                report = self.run_cli(False)
                self.assertFalse(report["errors"])
                change = report["corpora"]["held-out-2"]
                self.assertEqual(change["new_blocking_controls"], [control["id"]])
                self.assertEqual(len(change["controls"]["changes"]), 2)

    def test_detects_a_lost_hit_and_new_blocking_control(self):
        def edit(evidence):
            evidence["plants"][0].update(localized=False, matched_check_types=[], evidence=[])
            evidence["control_findings"][0]["severity"] = "warning"
        self.mutate(edit)
        report = self.run_cli(False)
        change = report["corpora"]["held-out-2"]
        self.assertEqual(change["lost_localized_hits"], [PAIRED_ROW["id"]])
        self.assertEqual(change["new_blocking_controls"], [CONTROL["id"]])

    def test_only_blocking_findings_and_lost_hits_fail(self):
        for severity in ("info", "warning", "error"):
            with self.subTest(severity=severity):
                self.write_case(self.candidate, self.case)
                self.mutate(lambda evidence: evidence["control_findings"].append({**CONTROL, "severity": severity}))
                report = self.run_cli(severity == "info")
                self.assertFalse(report["errors"])
                change = report["corpora"]["held-out-2"]
                self.assertEqual(change["lost_localized_hits"], [])
                self.assertEqual(change["new_blocking_controls"], [] if severity == "info" else [CONTROL["id"]])

        self.write_case(self.candidate, self.case)
        self.mutate(lambda evidence: evidence["plants"][0].update(localized=False, matched_check_types=[], evidence=[]))
        report = self.run_cli(False)
        self.assertFalse(report["errors"])
        change = report["corpora"]["held-out-2"]
        self.assertEqual(change["lost_localized_hits"], [PAIRED_ROW["id"]])
        self.assertEqual(change["new_blocking_controls"], [])

    def test_missing_evidence_fails_even_if_both_sides_omit_the_corpus(self):
        for side in (self.baseline, self.candidate):
            (side / "held-out-2.json").unlink()
        self.assertTrue(self.run_cli(False)["errors"])

    def test_incompatible_hashes_or_fixture_counts_do_not_compare(self):
        for edit in (
            lambda d: d.update(scorer_sha256="e" * 64),
            lambda d: d.update(corpus_sha256="e" * 64),
            lambda d: d.update(excluded_plant_ids=["draft.excluded"]),
            lambda d: d["fixture_counts"]["draft"].update(chapters=3),
            lambda d: d["fixture_counts"]["draft"].update(plants=True),
            lambda d: d.update(version=True),
            lambda d: d["plants"][0].update(id="different.case"),
            lambda d: d["control_findings"][0].pop("severity"),
            lambda d: d["plants"][0].update(evidence=[]),
        ):
            with self.subTest(edit=edit):
                path = self.candidate / "held-out-2.json"
                path.write_bytes((self.baseline / path.name).read_bytes())
                self.mutate(edit)
                self.assertTrue(self.run_cli(False)["errors"])
