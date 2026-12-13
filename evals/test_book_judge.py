"""Exercise the blind-book evaluation through its offline CLI."""
from __future__ import annotations

import hashlib
import itertools
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import book_judge


SCRIPT = Path(__file__).with_name("book_judge.py")
ARMS = ["stock-one", "stock-two", "new-build"]
AUDIENCE = "Adults who enjoy short mysteries."


def manifest():
    books = []
    for brief_id, names in [
        ("brief-one", ("Ada", "Bea", "Cora")),
        ("brief-two", ("Dara", "Emi", "Fay")),
    ]:
        for arm_index, (arm, name) in enumerate(zip(ARMS, names)):
            books.append({
                "arm": arm,
                "brief_id": brief_id,
                "audience": AUDIENCE,
                "model": "matched-model",
                "effort": "matched-effort",
                "brief_sha256": hashlib.sha256(brief_id.encode()).hexdigest(),
                "protocol_sha256": "a" * 64,
                "binary_sha256": str(arm_index + 1) * 64,
                "receipt_sha256": str(len(books) + 1) * 64,
                "chapters": [
                    {"number": 1, "text": f"{name} hid the key.\n\nThe fog lifted."},
                    {"number": 2, "text": f"{name} opened the lock. The door gave way."},
                ],
            })
    return {"schema_version": 1, "arms": list(ARMS), "books": books}


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8"))


def write_json(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")


class BookJudgeTest(unittest.TestCase):
    def setUp(self):
        work_dir = tempfile.TemporaryDirectory()
        self.addCleanup(work_dir.cleanup)
        self.root = Path(work_dir.name)
        self.manifest_path = self.root / "manifest.json"
        self.output = self.root / "comparison"
        self.responses = self.root / "responses"
        self.responses.mkdir()
        self.key = self.output / "private" / "key.json"

    def command(self, *args):
        return subprocess.run(
            [sys.executable, str(SCRIPT), *map(str, args)],
            capture_output=True,
            text=True,
            check=False,
        )

    def pack_result(self, data):
        write_json(self.manifest_path, data)
        return self.command("pack", self.manifest_path, self.output, "--seed", "test-rng-seed")

    def pack(self, data=None):
        result = self.pack_result(data if data is not None else manifest())
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(Path(report["private_key"]), self.key)
        return report

    def test_book_judge_balances_all_pairs_without_private_metadata(self):
        data = manifest()
        data["books"][0]["chapters"][0]["private_note"] = "private-chapter-source"
        report = self.pack(data)
        reader_root = Path(report["readers_directory"])
        self.assertEqual(reader_root, self.output / "readers")
        self.assertEqual(report["packet_count"], 12)

        folders = sorted(reader_root.iterdir())
        self.assertEqual(len(folders), 12)
        key = read_json(self.key)
        self.assertEqual(key["schema_version"], 1)
        assignments = {}
        labels_seen = set()
        for folder in folders:
            self.assertEqual(
                {p.name for p in folder.iterdir()},
                {"packet.json", "manuscripts.txt", "instructions.txt", "response-template.json"},
            )
            packet_path = folder / "packet.json"
            packet = read_json(packet_path)
            template = read_json(folder / "response-template.json")
            self.assertEqual(set(packet), {"schema_version", "packet_id", "audience", "books"})
            self.assertEqual(packet["schema_version"], 1)
            self.assertEqual(packet["packet_id"], folder.name)
            self.assertEqual(packet["audience"], AUDIENCE)
            self.assertEqual(template["packet_id"], folder.name)
            self.assertEqual(
                template["packet_sha256"], hashlib.sha256(packet_path.read_bytes()).hexdigest()
            )
            self.assertEqual(len(packet["books"]), 2)
            private = key["packets"][folder.name]
            arms = []
            for book in packet["books"]:
                self.assertEqual(set(book), {"label", "chapters"})
                label = book["label"]
                self.assertNotIn(label, labels_seen)
                labels_seen.add(label)
                arm = private["labels"][label]
                arms.append(arm)
                source = next(
                    item for item in data["books"]
                    if item["brief_id"] == private["brief_id"] and item["arm"] == arm
                )
                self.assertEqual(book["chapters"], [
                    {"number": chapter["number"], "text": chapter["text"]}
                    for chapter in source["chapters"]
                ])
            assignments.setdefault(private["brief_id"], []).append(tuple(arms))
            for file in folder.iterdir():
                public = file.read_text(encoding="utf-8")
                for secret in (*ARMS, "brief-one", "brief-two", "matched-model", "matched-effort",
                               "binary_sha256", "receipt_sha256", "protocol_sha256",
                               "brief_sha256", "test-rng-seed", "private/key.json",
                               "private-chapter-source"):
                    self.assertNotIn(secret, public)
        self.assertEqual(set(assignments), {"brief-one", "brief-two"})
        for orders in assignments.values():
            self.assertCountEqual(orders, itertools.permutations(ARMS, 2))

    def test_book_judge_supplies_readable_manuscripts_in_the_same_order(self):
        self.pack()
        folder = self.pair_folders()[0]
        packet = read_json(folder / "packet.json")
        readable = folder / "manuscripts.txt"
        self.assertTrue(readable.is_file(), "missing plain-text manuscripts")
        plain = readable.read_text(encoding="utf-8")
        self.assertIn(AUDIENCE, plain)
        first, second = packet["books"]
        self.assertLess(plain.index(first["label"]), plain.index(second["label"]))
        for book in packet["books"]:
            self.assertIn(book["chapters"][0]["text"], plain)
            self.assertIn(book["chapters"][-1]["text"], plain)
        self.assertIn("The fog lifted.", plain)
        self.assertNotIn(r"\n", plain)

    def test_book_judge_rejects_missing_arms_and_duplicate_books(self):
        missing = manifest()
        missing["books"].pop(0)
        duplicate = manifest()
        duplicate["books"].append(duplicate["books"][0])
        for data, diagnostic in [(missing, "missing arm"), (duplicate, "duplicate book")]:
            with self.subTest(diagnostic=diagnostic):
                result = self.pack_result(data)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(diagnostic, result.stderr)
                self.assertFalse(self.output.exists())

    def test_book_judge_rejects_reused_brief_digest_and_arm_binary_changes(self):
        aliases = manifest()
        for book in aliases["books"][3:]:
            book["brief_sha256"] = aliases["books"][0]["brief_sha256"]
        changed_binary = manifest()
        changed_binary["books"][3]["binary_sha256"] = "f" * 64
        for data, diagnostic in [
            (aliases, "duplicate brief_sha256"), (changed_binary, "mismatched binary_sha256"),
        ]:
            with self.subTest(diagnostic=diagnostic):
                result = self.pack_result(data)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(diagnostic, result.stderr)
                self.assertFalse(self.output.exists())

    def test_book_judge_rejects_a_duplicate_visible_pair_with_swapped_arms(self):
        data = manifest()
        books = data["books"]
        books[3]["chapters"] = books[1]["chapters"]
        books[4]["chapters"] = books[0]["chapters"]
        result = self.pack_result(data)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("duplicate visible comparison", result.stderr)
        self.assertIn("stock-one", result.stderr)
        self.assertIn("stock-two", result.stderr)
        self.assertFalse(self.output.exists())

    def test_book_judge_rejects_a_duplicate_visible_pair_in_retained_v1_packets(self):
        data = manifest()
        books = data["books"]
        books[3]["chapters"] = books[1]["chapters"]
        books[4]["chapters"] = books[0]["chapters"]

        # The original v1 packer allowed these two separately valid briefs
        # in one tree. Assemble that retained schema without a Git dependency.
        self.pack({**data, "books": books[:3]})
        second_output = self.root / "second-comparison"
        write_json(self.manifest_path, {**data, "books": books[3:]})
        result = self.command("pack", self.manifest_path, second_output, "--seed", "second-order")
        self.assertEqual(result.returncode, 0, result.stderr)
        second = read_json(second_output / "private" / "key.json")
        key = read_json(self.key)
        self.assertEqual((key["schema_version"], second["schema_version"]), (1, 1))
        key["brief_ids"].extend(second["brief_ids"])
        key["packets"].update(second["packets"])
        write_json(self.manifest_path, data)
        key["manifest_sha256"] = hashlib.sha256(self.manifest_path.read_bytes()).hexdigest()
        write_json(self.key, key)
        for folder in (second_output / "readers").iterdir():
            folder.rename(self.output / "readers" / folder.name)

        for brief in key["brief_ids"]:
            for number, folder in enumerate(self.pair_folders(brief=brief)):
                self.save_review(self.review(folder, f"{brief}-{number}"))
        self.rejects_score("duplicate visible comparison")

    def replace_retained_orders(self, books, replace_order):
        self.pack()
        second_output = self.root / "second-comparison"
        second_manifest = self.root / "second-manifest.json"
        write_json(second_manifest, {"schema_version": 1, "arms": ARMS, "books": books})
        result = self.command("pack", second_manifest, second_output, "--seed", "second-order")
        self.assertEqual(result.returncode, 0, result.stderr)
        second = read_json(second_output / "private" / "key.json")

        def display_order(root, packet_id, assignment):
            books = read_json(root / "readers" / packet_id / "packet.json")["books"]
            return tuple(assignment["labels"][book["label"]] for book in books)

        replacements = {
            display_order(second_output, packet_id, assignment): (packet_id, assignment)
            for packet_id, assignment in second["packets"].items()
        }
        key = read_json(self.key)
        for packet_id, assignment in list(key["packets"].items()):
            if assignment["brief_id"] != "brief-one":
                continue
            order = display_order(self.output, packet_id, assignment)
            if replace_order(order):
                new_id, new_assignment = replacements[order]
                (second_output / "readers" / new_id).rename(self.output / "readers" / new_id)
                del key["packets"][packet_id]
                key["packets"][new_id] = new_assignment
        write_json(self.key, key)

    def test_book_judge_rejects_different_manuscripts_in_swapped_orders(self):
        books = manifest()["books"][:3]
        books[0]["chapters"][1]["text"] = "Ada kept the lock closed. The key fell."
        self.replace_retained_orders(books, lambda order: order == ("stock-two", "stock-one"))
        for number, folder in enumerate(self.pair_folders()):
            self.save_review(self.review(folder, f"mixed-reader-{number}"))
        self.rejects_score("mismatched manuscript")

    def test_book_judge_rejects_different_manuscripts_across_matchups(self):
        books = manifest()["books"][:3]
        books[0]["chapters"][1]["text"] = "Ada kept the lock closed. The key fell."
        alternate_pair = ("stock-one", "new-build")
        self.replace_retained_orders(books, lambda order: set(order) == set(alternate_pair))
        for number, folder in enumerate(self.pair_folders(arms=alternate_pair)):
            self.save_review(self.review(folder, f"mixed-reader-{number}"))
        self.rejects_score("mismatched manuscript")

    def test_book_judge_rejects_different_audience_across_matchups(self):
        books = manifest()["books"][:3]
        for book in books:
            book["audience"] = "Readers aged ten to twelve."
        alternate_pair = ("stock-one", "new-build")
        self.replace_retained_orders(books, lambda order: set(order) == set(alternate_pair))
        for number, folder in enumerate(self.pair_folders(arms=alternate_pair)):
            self.save_review(self.review(folder, f"mixed-reader-{number}"))
        self.rejects_score("mismatched audience")

    def test_book_judge_counts_same_manuscripts_with_a_different_audience_as_distinct(self):
        data = manifest()
        for book, source in zip(data["books"][3:], data["books"][:3]):
            book["audience"] = "Readers aged ten to twelve."
            book["chapters"] = source["chapters"]
        self.assertEqual(self.pack(data)["packet_count"], 12)
        for brief in ("brief-one", "brief-two"):
            for number, folder in enumerate(self.pair_folders(brief=brief)):
                self.save_review(self.review(folder, f"{brief}-{number}"))
        self.assertEqual(self.scored_pair()["wins"], {"stock-one": 2, "stock-two": 0})

    def test_book_judge_rejects_a_reused_receipt_even_with_different_hash_case(self):
        data = manifest()
        data["books"][0]["receipt_sha256"] = "e" * 64
        data["books"][4]["receipt_sha256"] = "E" * 64
        result = self.pack_result(data)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("duplicate receipt_sha256", result.stderr)
        self.assertFalse(self.output.exists())

    def test_book_judge_rejects_a_lost_ending_and_noncontiguous_chapters(self):
        missing = manifest()
        missing["books"][0]["chapters"].pop()
        skipped = manifest()
        skipped["books"][0]["chapters"][1]["number"] = 3
        blank = manifest()
        blank["books"][0]["chapters"][1]["text"] = "\n\t"
        for data, diagnostic in [
            (missing, "chapter count"), (skipped, "contiguous"), (blank, "chapter text"),
        ]:
            with self.subTest(diagnostic=diagnostic):
                result = self.pack_result(data)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(diagnostic, result.stderr)
                self.assertFalse(self.output.exists())

    def test_book_judge_requires_matching_inputs_and_valid_digest_fields(self):
        for field in ("audience", "model", "effort", "brief_sha256", "protocol_sha256",
                      "binary_sha256", "receipt_sha256"):
            with self.subTest(field=field):
                data = manifest()
                data["books"][0][field] = (
                    "c" * 64 if field in ("brief_sha256", "protocol_sha256") else "other"
                )
                result = self.pack_result(data)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(field, result.stderr)
                self.assertFalse(self.output.exists())

    def test_book_judge_requires_a_new_packet_directory(self):
        self.output.mkdir()
        sentinel = self.output / "previous"
        sentinel.write_text("retain me", encoding="utf-8")
        result = self.pack_result(manifest())
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("already exists", result.stderr)
        self.assertEqual(sentinel.read_text(encoding="utf-8"), "retain me")
        self.assertEqual(list(self.output.iterdir()), [sentinel])

    def test_book_judge_rejects_ambiguous_json_members(self):
        raw = json.dumps(manifest()).replace(
            '"schema_version": 1', '"schema_version": 0, "schema_version": 1'
        )
        self.manifest_path.write_text(raw, encoding="utf-8")
        result = self.command("pack", self.manifest_path, self.output, "--seed", "test-rng-seed")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("duplicate JSON member", result.stderr)
        self.assertFalse(self.output.exists())

    def pair_folders(self, brief="brief-one", arms=("stock-one", "stock-two")):
        key = read_json(self.key)
        return [
            self.output / "readers" / packet_id
            for packet_id, assignment in key["packets"].items()
            if assignment["brief_id"] == brief and set(assignment["labels"].values()) == set(arms)
        ]

    def review(self, folder, reader_id, choice="stock-one", kind="pilot"):
        packet = read_json(folder / "packet.json")
        response = read_json(folder / "response-template.json")
        labels = read_json(self.key)["packets"][folder.name]["labels"]
        response.update(
            reader_id=reader_id,
            reader_kind=kind,
            choice=next((label for label, arm in labels.items() if arm == choice), choice),
            choice_reason="A clear consequence makes me curious about what follows.",
        )
        for book in packet["books"]:
            first, last = book["chapters"][0], book["chapters"][-1]
            early = {"chapter": first["number"], "quote": first["text"].split(".")[0] + "."}
            late = {"chapter": last["number"], "quote": last["text"].split()[-1]}
            response["reviews"][book["label"]] = {
                "read_chapters": [chapter["number"] for chapter in book["chapters"]],
                "first_attention_loss": None,
                "character_consequence": {"early": early, "late": late, "note": "The key matters."},
                "setup_payoff": {"early": early, "late": late, "note": "The lock opens."},
                "voice": "The verbs are direct.",
                "momentum": "The fog slows the opening before the lock.",
                "revision_priority": "Clarify why the key was hidden. Keep the opening image.",
                "ending": {**late, "note": "Opening the lock resolves the question."},
            }
        return response

    def save_review(self, response, filename=None):
        name = filename or f"{response['reader_id']}.json"
        write_json(self.responses / name, response)

    def score_result(self, *args):
        return self.command("score", self.key, self.responses, *args)

    def scored_pair(self, kind="pilot", arms=("stock-one", "stock-two")):
        result = self.score_result()
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(report["schema_version"], 1)
        return next(
            matchup for matchup in report["by_reader_kind"][kind]["matchups"]
            if matchup["arms"] == list(arms)
        )

    def rejects_score(self, diagnostic):
        result = self.score_result()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(diagnostic, result.stderr)
        self.assertEqual(result.stdout, "")

    def rejects_manifest_score(self, diagnostic):
        result = self.score_result("--manifest", self.manifest_path)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn(diagnostic, result.stderr)
        self.assertEqual(result.stdout, "")

    def test_book_judge_manifest_score_preserves_partial_votes_and_cohorts(self):
        self.pack()
        first, second = self.pair_folders()
        self.save_review(self.review(first, "pilot-first", choice="stock-two"))
        self.save_review(self.review(second, "human-second", kind="human"))
        partial = self.review(self.pair_folders(brief="brief-two")[0], "partial")
        for review in partial["reviews"].values():
            review.update(
                read_chapters=[1], character_consequence=None, setup_payoff=None, ending=None
            )
        self.save_review(partial)

        result = self.score_result("--manifest", self.manifest_path)
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(report, book_judge.score(self.key, self.responses))
        self.assertEqual(report, book_judge.score(
            self.key, self.responses, manifest_path=self.manifest_path,
        ))
        for kind in ("pilot", "human"):
            pair = report["by_reader_kind"][kind]["matchups"][0]
            self.assertEqual(pair["wins"], {"stock-one": 0, "stock-two": 0})
            self.assertEqual(pair["briefs"][0]["status"], "missing")
            self.assertEqual(
                {order["status"] for order in pair["briefs"][0]["orders"]},
                {"valid", "missing_response"},
            )
        self.assertEqual(
            report["by_reader_kind"]["pilot"]["matchups"][0]["briefs"][1]["status"],
            "incomplete",
        )

    def test_book_judge_manifest_score_requires_original_manifest_bytes(self):
        self.pack()
        original = self.manifest_path.read_bytes()
        self.manifest_path.write_bytes(original + b"\n")
        self.rejects_manifest_score("manifest_sha256")
        for field, value in (("model", "other-model"), ("binary_sha256", "e" * 64)):
            with self.subTest(field=field):
                changed = manifest()
                for book in changed["books"]:
                    if field == "model" or book["arm"] == "new-build":
                        book[field] = value
                write_json(self.manifest_path, changed)
                self.rejects_manifest_score("manifest_sha256")

    def test_book_judge_manifest_score_checks_exact_key_arms_and_brief_ids(self):
        self.pack()
        key = read_json(self.key)
        # Rewrite every reference consistently so legacy scoring has no reason to reject it.
        key["arms"][-1] = "new-build-alias"
        for assignment in key["packets"].values():
            assignment["labels"] = {
                label: "new-build-alias" if arm == "new-build" else arm
                for label, arm in assignment["labels"].items()
            }
        write_json(self.key, key)
        self.assertEqual(self.score_result().returncode, 0)
        self.rejects_manifest_score("manifest arms")

        key["arms"] = list(ARMS)
        key["brief_ids"][-1] = "brief-two-alias"
        for assignment in key["packets"].values():
            assignment["labels"] = {
                label: "new-build" if arm == "new-build-alias" else arm
                for label, arm in assignment["labels"].items()
            }
            if assignment["brief_id"] == "brief-two":
                assignment["brief_id"] = "brief-two-alias"
        write_json(self.key, key)
        self.assertEqual(self.score_result().returncode, 0)
        self.rejects_manifest_score("manifest brief IDs")

    def test_book_judge_manifest_score_rejects_mapped_arm_swap(self):
        self.pack()
        key = read_json(self.key)
        swap = {"stock-one": "stock-two", "stock-two": "stock-one"}
        for assignment in key["packets"].values():
            assignment["labels"] = {
                label: swap.get(arm, arm) for label, arm in assignment["labels"].items()
            }
        write_json(self.key, key)
        self.assertEqual(self.score_result().returncode, 0)
        self.rejects_manifest_score("manifest packet payload")

    def test_book_judge_manifest_score_rejects_spliced_reader_folders(self):
        books = manifest()["books"][:3]
        for book in books:
            book["model"] = "other-model"
        books[2]["binary_sha256"] = "e" * 64
        books[2]["chapters"][1]["text"] = "Cora cut the cord. The bell rang."
        self.replace_retained_orders(books, lambda order: "new-build" in order)
        arms = ("stock-one", "new-build")
        for number, folder in enumerate(self.pair_folders(arms=arms)):
            self.save_review(self.review(folder, f"mixed-{number}", choice="new-build"))
        self.assertEqual(self.scored_pair(arms=arms)["briefs"][0]["winner"], "new-build")
        self.rejects_manifest_score("manifest packet payload")

    def test_book_judge_manifest_score_rejects_a_reissued_brief_with_changed_audience(self):
        books = manifest()["books"][:3]
        for book in books:
            book["audience"] = "Children reading their first mysteries."
        self.replace_retained_orders(books, lambda _order: True)
        self.assertEqual(self.score_result().returncode, 0)
        self.rejects_manifest_score("manifest packet payload")

    def test_book_judge_manifest_score_rejects_rehashed_reader_text(self):
        self.pack()
        folder = self.pair_folders()[0]
        manuscripts = folder / "manuscripts.txt"
        manuscripts.write_bytes(manuscripts.read_bytes() + b"\nAn added ending.\n")
        key = read_json(self.key)
        key["packets"][folder.name]["files"]["manuscripts.txt"] = hashlib.sha256(
            manuscripts.read_bytes()
        ).hexdigest()
        write_json(self.key, key)
        self.assertEqual(self.score_result().returncode, 0)
        self.rejects_manifest_score("manifest readable manuscripts")

    def test_book_judge_scores_consensus_once_per_brief_for_each_reader_kind(self):
        self.pack()
        for number, folder in enumerate(self.pair_folders()):
            self.save_review(self.review(folder, f"pilot-{number}", choice="stock-two"))
            self.save_review(self.review(folder, f"human-{number}", choice="stock-one", kind="human"))
        for kind, winner in [("pilot", "stock-two"), ("human", "stock-one")]:
            with self.subTest(kind=kind):
                pair = self.scored_pair(kind)
                self.assertEqual(pair["wins"], {arm: int(arm == winner) for arm in pair["arms"]})
                self.assertEqual(pair["counts"]["winner"], 1)
                self.assertEqual(pair["counts"]["missing"], 1)
                self.assertEqual([row["brief_id"] for row in pair["briefs"]], ["brief-one", "brief-two"])
                row = pair["briefs"][0]
                self.assertEqual(row["winner"], winner)
                self.assertEqual([order["arm"] for order in row["orders"]], [winner, winner])
                self.assertNotEqual(row["orders"][0]["choice"], row["orders"][1]["choice"])

    def test_book_judge_distinguishes_ties_from_swapped_order_disagreement(self):
        self.pack()
        for number, folder in enumerate(self.pair_folders()):
            self.save_review(self.review(folder, f"tie-{number}", choice="tie"))
        for number, folder in enumerate(self.pair_folders(brief="brief-two")):
            packet = read_json(folder / "packet.json")
            self.save_review(self.review(folder, f"first-{number}", choice=packet["books"][0]["label"]))
        pair = self.scored_pair()
        self.assertEqual([row["status"] for row in pair["briefs"]], ["tie", "disagreement"])
        self.assertEqual(pair["wins"], {"stock-one": 0, "stock-two": 0})
        self.assertEqual(pair["counts"]["tie"], 1)
        self.assertEqual(pair["counts"]["disagreement"], 1)

    def test_book_judge_tracks_missing_votes_and_incomplete_reads(self):
        self.pack()
        folder = self.pair_folders()[0]
        self.save_review(self.review(folder, "no-vote", choice=None))
        partial = self.review(self.pair_folders(brief="brief-two")[0], "stopped")
        for review in partial["reviews"].values():
            review.update(
                read_chapters=[1], character_consequence=None, setup_payoff=None, ending=None
            )
        self.save_review(partial)
        pair = self.scored_pair()
        missing, incomplete = pair["briefs"]
        self.assertEqual(missing["status"], "missing")
        self.assertEqual(
            {order["status"] for order in missing["orders"]}, {"missing_choice", "missing_response"}
        )
        self.assertEqual(incomplete["status"], "incomplete")
        self.assertEqual(
            {order["status"] for order in incomplete["orders"]}, {"incomplete", "missing_response"}
        )
        self.assertEqual(pair["wins"], {"stock-one": 0, "stock-two": 0})

    def test_book_judge_identical_manuscripts_have_no_choice(self):
        data = manifest()
        data["books"][1]["chapters"] = data["books"][0]["chapters"]
        self.pack(data)
        for number, folder in enumerate(self.pair_folders()):
            self.save_review(self.review(folder, f"same-{number}", choice="no_choice"))
        pair = self.scored_pair()
        self.assertEqual(pair["briefs"][0]["status"], "no_choice")
        self.assertEqual(pair["counts"]["no_choice"], 1)
        self.assertEqual(pair["wins"], {"stock-one": 0, "stock-two": 0})
        self.assertEqual(self.scored_pair("human")["briefs"][0]["status"], "no_choice")
        altered = self.review(self.pair_folders()[0], "same-0", choice="stock-one")
        self.save_review(altered)
        self.rejects_score("identical manuscripts")

    def test_book_judge_rejects_duplicate_packets_and_readers(self):
        self.pack()
        first, second = self.pair_folders()
        self.save_review(self.review(first, "reader-one"))
        self.save_review(self.review(first, "reader-two"))
        self.rejects_score("duplicate packet response")
        (self.responses / "reader-two.json").unlink()
        self.save_review(self.review(second, "reader-one"), "second-reading.json")
        self.rejects_score("duplicate reader")

    def test_book_judge_rejects_any_choice_outside_packet_labels(self):
        self.pack()
        folder = self.pair_folders()[0]
        distinct_label = read_json(self.pair_folders()[1] / "packet.json")["books"][0]["label"]
        for choice in ("stock-one", distinct_label, "no_choice", []):
            with self.subTest(choice=choice):
                response = self.review(folder, "same-reader")
                response["choice"] = choice
                self.save_review(response)
                self.rejects_score("invalid choice for packet")

    def test_book_judge_rejects_fabricated_wrong_chapter_and_wrong_book_quotes(self):
        self.pack()
        folder = self.pair_folders()[0]
        first, second = read_json(folder / "packet.json")["books"]
        for anchor in [
            {"chapter": 1, "quote": "The sky fell."},
            {"chapter": 2, "quote": first["chapters"][0]["text"]},
            {"chapter": 1, "quote": second["chapters"][0]["text"]},
        ]:
            with self.subTest(anchor=anchor):
                response = self.review(folder, "reader")
                response["reviews"][first["label"]]["first_attention_loss"] = {**anchor, "note": "Slow."}
                self.save_review(response)
                self.rejects_score("quote does not match")

    def test_book_judge_rejects_early_late_evidence_out_of_order(self):
        self.pack()
        folder = self.pair_folders()[0]
        response = self.review(folder, "reader")
        review = next(iter(response["reviews"].values()))
        evidence = review["setup_payoff"]
        evidence["early"], evidence["late"] = evidence["late"], evidence["early"]
        self.save_review(response)
        self.rejects_score("early and late")

    def test_book_judge_accepts_ordered_nonoverlapping_one_chapter_anchors(self):
        data = manifest()
        for book in data["books"]:
            book["chapters"][0]["text"] += "\n" + book["chapters"].pop()["text"]
        self.pack(data)
        for number, folder in enumerate(self.pair_folders()):
            self.save_review(self.review(folder, f"reader-{number}"))
        self.assertEqual(self.scored_pair()["briefs"][0]["winner"], "stock-one")

    def test_book_judge_retains_valid_briefs_when_full_reads_leave_blank_answers(self):
        self.pack()
        for number, folder in enumerate(self.pair_folders()):
            self.save_review(self.review(folder, f"valid-{number}"))
        for number, folder in enumerate(self.pair_folders(brief="brief-two")):
            response = self.review(folder, f"blank-{number}")
            review = next(iter(response["reviews"].values()))
            review["character_consequence"] = None
            review["setup_payoff"]["note"] = " "
            if number == 0:
                response["choice"] = " "
            else:
                del response["choice_reason"]
                del review["voice"]
            self.save_review(response)
        pair = self.scored_pair()
        self.assertEqual(pair["wins"], {"stock-one": 1, "stock-two": 0})
        self.assertEqual([row["status"] for row in pair["briefs"]], ["winner", "incomplete"])
        withheld, provisional = pair["briefs"][1]["orders"]
        self.assertIsNone(withheld["choice"])
        self.assertEqual(provisional["arm"], "stock-one")
        for order in (withheld, provisional):
            self.assertTrue(order["chapter_coverage_complete"])
            self.assertFalse(order["questionnaire_complete"])
            self.assertTrue(
                any(field.endswith(".character_consequence") for field in order["unanswered"])
            )
        self.assertIn("choice_reason", provisional["unanswered"])

    def test_book_judge_rejects_malformed_and_fabricated_partial_answers(self):
        self.pack()
        folder = self.pair_folders()[0]
        for value, diagnostic in [
            (["not an evidence object"], "character_consequence"),
            ({"early": {"chapter": 1, "quote": "Made up."}, "late": None}, "quote does not match"),
        ]:
            with self.subTest(value=value):
                response = self.review(folder, "reader", choice=None)
                review = next(iter(response["reviews"].values()))
                review["character_consequence"] = value
                self.save_review(response)
                self.rejects_score(diagnostic)

    def test_book_judge_rejects_evidence_sliced_out_of_a_word(self):
        self.pack()
        folder = self.pair_folders()[0]
        response = self.review(folder, "reader")
        review = next(iter(response["reviews"].values()))
        review["character_consequence"]["early"]["quote"] = "h"
        self.save_review(response)
        self.rejects_score("quote must identify a complete passage")

    def test_book_judge_locates_a_repeated_unicode_refrain_by_its_occurrence(self):
        data = manifest()
        refrain = "«Ça va ?»"
        for book in data["books"]:
            book["chapters"][0]["text"] += f"\n{refrain}\n{refrain}"
        self.pack(data)
        folders = self.pair_folders()
        for number, folder in enumerate(folders):
            response = self.review(folder, f"reader-{number}")
            for review in response["reviews"].values():
                review["first_attention_loss"] = {
                    "chapter": 1, "quote": refrain, "note": "The repeated question slowed the scene."
                }
            self.save_review(response)
        self.rejects_score("ambiguous quote")
        for number, folder in enumerate(folders):
            response = read_json(self.responses / f"reader-{number}.json")
            for review in response["reviews"].values():
                review["first_attention_loss"]["occurrence"] = 2
            self.save_review(response)
        self.assertEqual(self.scored_pair()["briefs"][0]["winner"], "stock-one")
        response["reviews"][next(iter(response["reviews"]))]["first_attention_loss"]["occurrence"] = 3
        self.save_review(response)
        self.rejects_score("invalid occurrence")

    def test_book_judge_accepts_a_unique_single_character_line_as_a_quote(self):
        data = manifest()
        for book in data["books"]:
            book["chapters"][0]["text"] += "\n—"
        self.pack(data)
        for number, folder in enumerate(self.pair_folders()):
            response = self.review(folder, f"reader-{number}")
            for review in response["reviews"].values():
                review["first_attention_loss"] = {
                    "chapter": 1, "quote": "—", "note": "The line finishes on a break."
                }
            self.save_review(response)
        self.assertEqual(self.scored_pair()["briefs"][0]["winner"], "stock-one")

    def test_book_judge_rejects_anchors_in_chapters_the_reader_did_not_read(self):
        self.pack()
        folder = self.pair_folders()[0]
        response = self.review(folder, "reader")
        next(iter(response["reviews"].values()))["read_chapters"] = [1]
        self.save_review(response)
        self.rejects_score("chapter was not read")

    def test_book_judge_rejects_changed_public_packet_or_form(self):
        self.pack()
        folder = self.pair_folders()[0]
        self.save_review(self.review(folder, "reader"))
        for name in ("packet.json", "manuscripts.txt", "instructions.txt", "response-template.json"):
            with self.subTest(name=name):
                path = folder / name
                self.assertTrue(path.is_file())
                original = path.read_bytes()
                path.write_bytes(original + b"\n")
                self.rejects_score("altered packet")
                path.write_bytes(original)
        self.assertEqual(self.scored_pair()["briefs"][0]["status"], "missing")

    def test_book_judge_rejects_a_response_for_different_packet_bytes(self):
        self.pack()
        folder = self.pair_folders()[0]
        response = self.review(folder, "reader")
        response["packet_sha256"] = "d" * 64
        self.save_review(response)
        self.rejects_score("packet_sha256")
