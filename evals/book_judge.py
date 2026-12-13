#!/usr/bin/env python3
"""Prepare and score offline, blinded comparisons of complete manuscripts."""

from __future__ import annotations

import argparse
import hashlib
from itertools import combinations
import json
from pathlib import Path
import random
import re
import secrets
import shutil
import sys
import unicodedata


SCHEMA_VERSION = 1
DIGEST = re.compile(r"[0-9a-fA-F]{64}")
INPUT_FIELDS = ("audience", "model", "effort", "brief_sha256", "protocol_sha256")
DIGEST_FIELDS = ("brief_sha256", "protocol_sha256", "binary_sha256", "receipt_sha256")
PACKET_FILES = ("packet.json", "manuscripts.txt", "instructions.txt", "response-template.json")
READER_KINDS = ("pilot", "human")

INSTRUCTIONS = """Read both books in manuscripts.txt in the order shown. packet.json contains
the same prose and labels in JSON. The audience description applies to both
books. Base your answers on the supplied prose.

Copy response-template.json and preserve the packet ID, packet SHA-256, and
book labels. The coordinator supplies the reader ID and kind. List the chapter
numbers you actually read for each book. Enter the label of the book you
would voluntarily keep reading, "tie" for equal preference, or "no_choice"
if the texts are identical. Use null if you cannot give a choice. Explain
your choice in choice_reason.

- In first_attention_loss, give the chapter, exact quote, and reason you
  first lost interest or became confused. Use null if your attention held.
- In character_consequence, explain what a character's choice cost or
  changed. Give "early" and "late" anchors and a "note" that connects them.
- In setup_payoff, explain which early setup the book paid off, deferred,
  or left open. Give "early" and "late" anchors and a "note" on their connection.
- In voice, describe a distinctive narrative or character voice, or where
  you had difficulty telling voices apart.
- In momentum, describe what made you want to read on or pause.
- In revision_priority, name the most valuable revision and what to preserve.
- In ending, quote from the final chapter and explain what earns the ending
  or what remains unearned. Consider intentional ambiguity and quiet endings.

An anchor is {"chapter": 1, "quote": "Exact text from the cited chapter"}.
Add "note" to first_attention_loss and ending. In character_consequence and
setup_payoff, cite two different chapters if the book has more than one. In
a one-chapter book, cite an earlier passage and a non-overlapping later
passage. If a consequence or payoff is weak or absent, cite the prose you
checked and describe what is missing. If you stopped reading, list only
the chapters you read and leave fields you cannot answer as null. Preserve
spelling, punctuation, and line breaks in quotes. Cite a complete phrase or
a standalone line. If the passage repeats, add an "occurrence" number starting
at 1 among the complete matches in that chapter. Return the completed JSON
to the coordinator separately from the packet.
"""


def unique_members(pairs):
    result = {}
    for name, value in pairs:
        if name in result:
            raise ValueError(f"duplicate JSON member: {name!r}")
        result[name] = value
    return result


def parse_json(data):
    return json.loads(data.decode("utf-8"), object_pairs_hook=unique_members)


def json_bytes(value):
    return (json.dumps(value, ensure_ascii=False, indent=2) + "\n").encode("utf-8")


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def versioned_object(value, description):
    if (
        not isinstance(value, dict)
        or type(value.get("schema_version")) is not int
        or value["schema_version"] != SCHEMA_VERSION
    ):
        raise ValueError(f"{description} requires schema_version {SCHEMA_VERSION}")
    return value


def nonblank(value, description):
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{description} must be a nonblank string")
    return value


def validated_digest(value, description):
    if not isinstance(value, str) or not DIGEST.fullmatch(value):
        raise ValueError(f"{description} must be a hexadecimal SHA-256 digest")
    return value.lower()


def validate_arms(arms):
    if (
        not isinstance(arms, list)
        or len(arms) != 3
        or any(not isinstance(arm, str) or not arm.strip() for arm in arms)
        or len(set(arms)) != 3
    ):
        raise ValueError("arms must contain three distinct nonblank strings")
    return arms


def public_chapters(chapters, description):
    if not isinstance(chapters, list) or not chapters:
        raise ValueError(f"{description} needs a nonempty chapter list")
    result = []
    for number, chapter in enumerate(chapters, start=1):
        if (
            not isinstance(chapter, dict)
            or type(chapter.get("number")) is not int
            or chapter["number"] != number
        ):
            raise ValueError(f"{description} needs contiguous chapter numbers starting at 1")
        text = nonblank(chapter.get("text"), f"{description} chapter text at {number}")
        result.append({"number": number, "text": text})
    return result


def register_visible_comparison(comparisons, brief_id, pair, audience, manuscript_digests):
    comparison = (pair, audience, tuple(sorted(manuscript_digests)))
    previous = comparisons.setdefault(comparison, brief_id)
    if previous != brief_id:
        raise ValueError(
            f"duplicate visible comparison for {pair} in briefs {previous!r} and {brief_id!r}"
        )


def load_manifest(data):
    manifest = versioned_object(parse_json(data), "manifest")
    arms = validate_arms(manifest.get("arms"))
    books = manifest.get("books")
    if not isinstance(books, list) or not books:
        raise ValueError("manifest needs a nonempty list of books")

    briefs = {}
    receipts = set()
    for book in books:
        if not isinstance(book, dict):
            raise ValueError("each book must be an object")
        arm = book.get("arm")
        if arm not in arms:
            raise ValueError(f"invalid book arm: {arm!r}")
        brief_id = nonblank(book.get("brief_id"), "brief_id")
        description = f"book {brief_id!r}/{arm!r}"
        matched = briefs.setdefault(brief_id, {})
        if arm in matched:
            raise ValueError(f"duplicate book: {description}")
        identity = {
            field: nonblank(book.get(field), f"{description} {field}")
            for field in ("audience", "model", "effort")
        }
        for field in DIGEST_FIELDS:
            identity[field] = validated_digest(book.get(field), f"{description} {field}")
        receipt = identity["receipt_sha256"]
        if receipt in receipts:
            raise ValueError(f"duplicate receipt_sha256 for {description}")
        receipts.add(receipt)
        matched[arm] = {**identity, "chapters": public_chapters(book.get("chapters"), description)}

    seen_brief_digests = set()
    arm_binaries = {}
    comparisons = {}
    for brief_id, matched in briefs.items():
        missing = [arm for arm in arms if arm not in matched]
        if missing:
            raise ValueError(f"brief {brief_id!r} missing arms: {missing}")
        reference = matched[arms[0]]
        brief_digest = reference["brief_sha256"]
        if brief_digest in seen_brief_digests:
            raise ValueError(f"duplicate brief_sha256 for brief {brief_id!r}")
        seen_brief_digests.add(brief_digest)
        for arm in arms:
            digest = matched[arm]["binary_sha256"]
            if arm_binaries.setdefault(arm, digest) != digest:
                raise ValueError(f"brief {brief_id!r} has mismatched binary_sha256 in arm {arm!r}")
        for arm in arms[1:]:
            for field in INPUT_FIELDS:
                if matched[arm][field] != reference[field]:
                    raise ValueError(f"brief {brief_id!r} has mismatched {field} in arm {arm!r}")
            if len(matched[arm]["chapters"]) != len(reference["chapters"]):
                raise ValueError(f"brief {brief_id!r} has mismatched chapter count in arm {arm!r}")

        manuscripts = {arm: sha256(json_bytes(matched[arm]["chapters"])) for arm in arms}
        for pair in combinations(arms, 2):
            register_visible_comparison(
                comparisons, brief_id, pair, reference["audience"], (manuscripts[arm] for arm in pair)
            )
    return arms, briefs


def response_template(packet_id, packet_sha256, labels):
    return {
        "schema_version": SCHEMA_VERSION,
        "packet_id": packet_id,
        "packet_sha256": packet_sha256,
        "reader_id": None,
        "reader_kind": None,
        "choice": None,
        "choice_reason": None,
        "reviews": {
            label: {
                "read_chapters": [],
                "first_attention_loss": None,
                "character_consequence": None,
                "setup_payoff": None,
                "voice": None,
                "momentum": None,
                "revision_priority": None,
                "ending": None,
            }
            for label in labels
        },
    }


def opaque_token(issued, size):
    while True:
        token = secrets.token_hex(size)
        if token not in issued:
            issued.add(token)
            return token


def readable_manuscripts(packet):
    blocks = [f"Audience\n{packet['audience']}"]
    for book in packet["books"]:
        blocks.append(f"Book {book['label']}")
        for chapter in book["chapters"]:
            blocks.append(f"Chapter {chapter['number']}\n\n{chapter['text']}")
    return ("\n\n".join(blocks) + "\n").encode("utf-8")


def anonymous_packet(packet_id, matched, labels):
    return {
        "schema_version": SCHEMA_VERSION,
        "packet_id": packet_id,
        "audience": matched[next(iter(labels.values()))]["audience"],
        "books": [
            {"label": label, "chapters": matched[arm]["chapters"]}
            for label, arm in labels.items()
        ],
    }


def write_packet(readers, brief_id, matched, order, issued):
    packet_id = opaque_token(issued, 12)
    labels = {opaque_token(issued, 6): arm for arm in order}
    packet_dir = readers / packet_id
    packet_dir.mkdir(mode=0o700)
    packet = anonymous_packet(packet_id, matched, labels)
    packet_bytes = json_bytes(packet)
    template = response_template(packet_id, sha256(packet_bytes), labels)
    files = {
        "packet.json": packet_bytes,
        "manuscripts.txt": readable_manuscripts(packet),
        "instructions.txt": INSTRUCTIONS.encode("utf-8"),
        "response-template.json": json_bytes(template),
    }
    for name, content in files.items():
        (packet_dir / name).write_bytes(content)
    return packet_id, {
        "brief_id": brief_id,
        "labels": labels,
        "files": {name: sha256(content) for name, content in files.items()},
    }


def pack(manifest_path, output, seed):
    data = manifest_path.read_bytes()
    arms, briefs = load_manifest(data)
    output = output.absolute()
    try:
        output.mkdir(mode=0o700)
    except FileExistsError:
        raise ValueError(f"output directory already exists: {output}") from None
    readers = output / "readers"
    key = output / "private" / "key.json"
    try:
        readers.mkdir(mode=0o700)
        key.parent.mkdir(mode=0o700)
        packets = {}
        rng = random.Random(seed)
        issued = set()
        for brief_id, matched in sorted(briefs.items()):
            for pair in combinations(arms, 2):
                order = pair if rng.random() < 0.5 else pair[::-1]
                for display_order in (order, order[::-1]):
                    packet_id, assignment = write_packet(
                        readers, brief_id, matched, display_order, issued
                    )
                    packets[packet_id] = assignment
        key.write_bytes(json_bytes({
            "schema_version": SCHEMA_VERSION,
            "manifest_sha256": sha256(data),
            "arms": arms,
            "brief_ids": sorted(briefs),
            "packets": packets,
        }))
    except (OSError, UnicodeError):
        shutil.rmtree(output)
        raise

    return {
        "schema_version": SCHEMA_VERSION,
        "private_key": str(key),
        "readers_directory": str(readers),
        "packet_count": len(packets),
    }


def verified_assignments(key_path, *, manifest_path=None):
    key = versioned_object(parse_json(key_path.read_bytes()), "private key")
    readers = key_path.parent.parent / "readers"
    arms = validate_arms(key.get("arms"))
    brief_ids = key.get("brief_ids")
    if (
        not isinstance(brief_ids, list)
        or not brief_ids
        or any(not isinstance(brief, str) or not brief.strip() for brief in brief_ids)
        or len(set(brief_ids)) != len(brief_ids)
    ):
        raise ValueError("private key needs unique nonblank brief IDs")
    manifest_briefs = None
    if manifest_path is not None:
        manifest_bytes = manifest_path.read_bytes()
        if sha256(manifest_bytes) != validated_digest(key.get("manifest_sha256"), "manifest_sha256"):
            raise ValueError("manifest_sha256 does not match the private key")
        manifest_arms, manifest_briefs = load_manifest(manifest_bytes)
        if arms != manifest_arms:
            raise ValueError("private key arms must match the manifest arms")
        if brief_ids != sorted(manifest_briefs):
            raise ValueError("private key brief IDs must match the manifest brief IDs")
    packets = key.get("packets")
    if not isinstance(packets, dict):
        raise ValueError("private key needs packet assignments")

    groups = {(brief, pair): [] for brief in brief_ids for pair in combinations(arms, 2)}
    assignments = {}
    comparisons = {}
    audiences = {}
    manuscripts = {}
    for packet_id, entry in packets.items():
        if not re.fullmatch(r"[0-9a-f]{24}", packet_id) or not isinstance(entry, dict):
            raise ValueError("invalid private packet assignment")
        files = entry.get("files")
        if not isinstance(files, dict) or set(files) != set(PACKET_FILES):
            raise ValueError(f"invalid file digests for packet {packet_id}")
        folder = readers / packet_id
        packet_bytes = (folder / "packet.json").read_bytes()
        for name in PACKET_FILES:
            raw = packet_bytes if name == "packet.json" else (folder / name).read_bytes()
            if sha256(raw) != files[name]:
                raise ValueError(f"altered packet {packet_id}: {name}")
        packet = versioned_object(parse_json(packet_bytes), f"packet {packet_id}")
        if packet.get("packet_id") != packet_id:
            raise ValueError(f"wrong packet identity for {packet_id}")

        labels = entry.get("labels")
        books = packet.get("books")
        if (
            not isinstance(labels, dict)
            or len(labels) != 2
            or not isinstance(books, list)
            or len(books) != 2
            or any(not isinstance(book, dict) for book in books)
            or any(arm not in arms for arm in labels.values())
            or set(labels) != {nonblank(book.get("label"), "book label") for book in books}
        ):
            raise ValueError(f"invalid book labels for packet {packet_id}")
        order = tuple(labels[book["label"]] for book in books)
        pair = tuple(arm for arm in arms if arm in order)
        brief_id = nonblank(entry.get("brief_id"), "brief_id")
        group = groups.get((brief_id, pair))
        if group is None:
            raise ValueError(f"unknown matchup in packet {packet_id}")
        if manifest_briefs is not None:
            # Resolve each opaque label in reader order to the exact private manifest
            # row, whose model and binary are covered by the original manifest digest.
            display_labels = {book["label"]: labels[book["label"]] for book in books}
            expected = anonymous_packet(packet_id, manifest_briefs[brief_id], display_labels)
            if sha256(json_bytes(expected)) != files["packet.json"]:
                raise ValueError(f"packet {packet_id} differs from its manifest packet payload")
            if sha256(readable_manuscripts(expected)) != files["manuscripts.txt"]:
                raise ValueError(f"packet {packet_id} differs from its manifest readable manuscripts")
        chapters = {
            book["label"]: public_chapters(book.get("chapters"), f"packet {packet_id}")
            for book in books
        }
        audience = nonblank(packet.get("audience"), f"packet {packet_id} audience")
        if audiences.setdefault(brief_id, audience) != audience:
            raise ValueError(f"brief {brief_id!r} has mismatched audience in packet {packet_id}")
        packet_digests = {}
        for label, chapter_list in chapters.items():
            arm = labels[label]
            digest = sha256(json_bytes(chapter_list))
            if manuscripts.setdefault((brief_id, arm), digest) != digest:
                raise ValueError(
                    f"brief {brief_id!r} has mismatched manuscript for arm {arm!r} "
                    f"in packet {packet_id}"
                )
            packet_digests[arm] = digest
        register_visible_comparison(comparisons, brief_id, pair, audience, packet_digests.values())
        group.append((order, packet_id))
        assignments[packet_id] = {
            "labels": labels,
            "chapters": chapters,
            "packet_sha256": files["packet.json"],
            "identical": books[0]["chapters"] == books[1]["chapters"],
        }

    for (brief, pair), entries in groups.items():
        if sorted(order for order, _ in entries) != sorted((pair, pair[::-1])):
            raise ValueError(f"brief {brief!r} needs both orders for pair {pair}")
    return arms, brief_ids, groups, assignments


def blank(value):
    return value is None or (isinstance(value, str) and not value.strip())


def text_answer(value, field):
    if blank(value):
        return None
    return nonblank(value, field)


def word_character(character):
    return character.isalnum() or unicodedata.category(character).startswith("M")


def splits_word(text, index):
    if not 0 < index < len(text):
        return False
    left = text[index - 1]
    right = text[index]
    joiners = "'’‐‑-"
    if left in joiners and index >= 2:
        left = text[index - 2]
    if right in joiners and index + 1 < len(text):
        right = text[index + 1]
    return word_character(left) and word_character(right)


def passage_positions(text, quote):
    """Find exact complete passages in chapter order for occurrence selection."""
    content = quote.strip()
    leading_space = len(quote) - len(quote.lstrip())
    has_words = any(character.isalnum() for character in content)
    positions = []
    offset = text.find(quote)
    while offset >= 0:
        start = offset + leading_space
        end = start + len(content)
        line_start = text.rfind("\n", 0, start) + 1
        line_end = text.find("\n", end)
        whole_line = text[line_start : line_end if line_end >= 0 else len(text)].strip() == content
        bounded_phrase = (
            len(content) > 1
            and has_words
            and not splits_word(text, start)
            and not splits_word(text, end)
        )
        if whole_line or bounded_phrase:
            positions.append((start, end))
        offset = text.find(quote, offset + 1)
    return positions


def validate_anchor(anchor, chapters, read, field):
    if blank(anchor):
        return None
    if not isinstance(anchor, dict):
        raise ValueError(f"{field} needs an object with a chapter and quote")
    number = anchor.get("chapter")
    quote = text_answer(anchor.get("quote"), f"{field} quote")
    if number is not None:
        if type(number) is not int or number not in chapters:
            raise ValueError(f"{field} has an invalid chapter number")
        if number not in read:
            raise ValueError(f"{field} chapter was not read")

    occurrence = anchor.get("occurrence")
    if occurrence is not None and (type(occurrence) is not int or occurrence < 1):
        raise ValueError(f"{field} has an invalid occurrence")
    if quote is None:
        return None
    if number is None:
        raise ValueError(f"{field} needs a chapter for its quote")
    text = chapters[number]
    if quote not in text:
        raise ValueError(f"{field} quote does not match the labeled book and chapter")
    positions = passage_positions(text, quote)
    if not positions:
        raise ValueError(f"{field} quote must identify a complete passage")
    if occurrence is None and len(positions) > 1:
        raise ValueError(f"{field} has an ambiguous quote; add context or specify its occurrence")
    if occurrence is not None and occurrence > len(positions):
        raise ValueError(f"{field} has an invalid occurrence")
    start, end = positions[(occurrence or 1) - 1]
    return number, start, end


def validate_noted_anchor(value, chapters, read, field):
    anchor = validate_anchor(value, chapters, read, field)
    note = text_answer(value.get("note"), f"{field} note") if isinstance(value, dict) else None
    return anchor, note


def validate_book_review(review, manuscript):
    if blank(review):
        review = {}
    if not isinstance(review, dict):
        raise ValueError("book review must be an object")
    chapters = {item["number"]: item["text"] for item in manuscript}
    read = review.get("read_chapters")
    if read is None:
        read = []
    if (
        not isinstance(read, list)
        or any(type(number) is not int or number not in chapters for number in read)
        or read != sorted(set(read))
    ):
        raise ValueError("read_chapters must list distinct chapter numbers in order")
    unanswered = []

    attention = review.get("first_attention_loss")
    if attention is not None:
        anchor, note = validate_noted_anchor(attention, chapters, read, "first_attention_loss")
        if anchor is None or note is None:
            unanswered.append("first_attention_loss")
    elif "first_attention_loss" not in review:
        unanswered.append("first_attention_loss")

    for field in ("character_consequence", "setup_payoff"):
        evidence = review.get(field)
        if blank(evidence):
            unanswered.append(field)
            continue
        if not isinstance(evidence, dict):
            raise ValueError(f"{field} requires early and late anchors and a note")
        early = validate_anchor(evidence.get("early"), chapters, read, f"{field}.early")
        late = validate_anchor(evidence.get("late"), chapters, read, f"{field}.late")
        note = text_answer(evidence.get("note"), f"{field} note")
        if early is not None and late is not None:
            early_chapter, _, early_end = early
            late_chapter, late_start, _ = late
            ordered = early_chapter < late_chapter or (len(chapters) == 1 and early_end <= late_start)
            if not ordered:
                raise ValueError(f"{field} early and late anchors must be in reading order")
        if early is None or late is None or note is None:
            unanswered.append(field)

    for field in ("voice", "momentum", "revision_priority"):
        if text_answer(review.get(field), field) is None:
            unanswered.append(field)

    ending, note = validate_noted_anchor(review.get("ending"), chapters, read, "ending")
    if ending is not None and ending[0] != len(chapters):
        raise ValueError("ending must quote the final chapter")
    if ending is None or note is None:
        unanswered.append("ending")
    return read, len(read) == len(chapters), unanswered


def validate_response(response, assignments):
    response = versioned_object(response, "response")
    packet_id = nonblank(response.get("packet_id"), "packet_id")
    assignment = assignments.get(packet_id)
    if assignment is None:
        raise ValueError(f"response refers to an unknown packet {packet_id!r}")
    if response.get("packet_sha256") != assignment["packet_sha256"]:
        raise ValueError(f"response packet_sha256 does not match packet {packet_id}")
    reader_id = nonblank(response.get("reader_id"), "reader_id").strip()
    kind = response.get("reader_kind")
    if kind not in READER_KINDS:
        raise ValueError(f"reader_kind must be one of {READER_KINDS}")

    labels = assignment["labels"]
    choice = response.get("choice")
    if blank(choice):
        choice = None
    allowed = ("no_choice",) if assignment["identical"] else (*labels, "tie")
    if choice is not None and choice not in allowed:
        if assignment["identical"]:
            raise ValueError("identical manuscripts require a no_choice or null response")
        raise ValueError(f"invalid choice for packet {packet_id}: {choice!r}")
    reason = text_answer(response.get("choice_reason"), "choice_reason")

    reviews = response.get("reviews")
    if blank(reviews):
        reviews = {}
    if not isinstance(reviews, dict) or set(reviews) - labels.keys():
        raise ValueError(f"reviews must use the two labels for packet {packet_id}")
    read_chapters = {}
    coverage = []
    unanswered = []
    for label, chapters in assignment["chapters"].items():
        try:
            read, complete, missing = validate_book_review(reviews.get(label), chapters)
        except ValueError as error:
            raise ValueError(f"review of {label}: {error}") from error
        read_chapters[label] = read
        coverage.append(complete)
        unanswered.extend(f"reviews.{label}.{field}" for field in missing)
    if choice is not None and reason is None:
        unanswered.append("choice_reason")

    chapter_coverage_complete = all(coverage)
    if not chapter_coverage_complete or unanswered:
        status = "incomplete"
    elif choice is None:
        status = "missing_choice"
    else:
        status = "valid"
    return kind, {
        "packet_id": packet_id,
        "reader_id": reader_id,
        "status": status,
        "choice": choice,
        "arm": labels.get(choice),
        "read_chapters": read_chapters,
        "chapter_coverage_complete": chapter_coverage_complete,
        "questionnaire_complete": not unanswered,
        "unanswered": unanswered,
    }


def load_responses(directory, assignments):
    if not directory.is_dir():
        raise ValueError(f"responses directory does not exist: {directory}")
    results = {}
    seen_readers = set()
    for path in sorted(directory.glob("*.json")):
        try:
            kind, reading = validate_response(parse_json(path.read_bytes()), assignments)
            response_key = kind, reading["packet_id"]
            reader_key = reading["reader_id"].casefold()
            if response_key in results:
                raise ValueError(f"duplicate packet response for {kind}/{reading['packet_id']}")
            if reader_key in seen_readers:
                raise ValueError(f"duplicate reader {reading['reader_id']!r}")
            results[response_key] = reading
            seen_readers.add(reader_key)
        except (ValueError, OSError) as error:
            raise ValueError(f"{path.name}: {error}") from error
    return results


def brief_outcome(orders, identical):
    if identical:
        return "no_choice", None
    if any(order["status"] == "incomplete" for order in orders):
        return "incomplete", None
    if any(order["status"] != "valid" for order in orders):
        return "missing", None
    first, second = (order["arm"] for order in orders)
    if first != second:
        return "disagreement", None
    return ("tie", None) if first is None else ("winner", first)


def score(key_path, responses_directory, *, manifest_path=None):
    arms, brief_ids, groups, assignments = verified_assignments(key_path, manifest_path=manifest_path)
    responses = load_responses(responses_directory, assignments)
    by_reader_kind = {}
    for kind in READER_KINDS:
        matchups = []
        for pair in combinations(arms, 2):
            briefs = []
            counts = dict.fromkeys(("winner", "tie", "missing", "incomplete", "disagreement",
                                    "no_choice"), 0)
            wins = dict.fromkeys(pair, 0)
            for brief_id in brief_ids:
                packet_ids = [packet_id for _, packet_id in groups[brief_id, pair]]
                orders = [
                    responses.get((kind, packet_id), {
                        "packet_id": packet_id, "status": "missing_response",
                    })
                    for packet_id in packet_ids
                ]
                identical = assignments[packet_ids[0]]["identical"]
                status, winner = brief_outcome(orders, identical)
                counts[status] += 1
                if winner is not None:
                    wins[winner] += 1
                briefs.append({
                    "brief_id": brief_id, "status": status, "winner": winner, "orders": orders,
                })
            matchups.append({"arms": list(pair), "briefs": briefs, "counts": counts, "wins": wins})
        by_reader_kind[kind] = {"matchups": matchups}
    return {
        "schema_version": SCHEMA_VERSION,
        "reader_kind_basis": "coordinator_supplied",
        "read_coverage_basis": "reader_reported",
        "by_reader_kind": by_reader_kind,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    pack_parser = commands.add_parser(
        "pack",
        help="create balanced packets and a private key",
        epilog="Share only a copy of the assigned reader folder. Keep the original comparison "
               "directory with the coordinator.",
    )
    pack_parser.add_argument("manifest", type=Path)
    pack_parser.add_argument("new_directory", type=Path)
    pack_parser.add_argument("--seed", required=True, help="seed for assignment order")
    score_parser = commands.add_parser("score", help="validate responses and count by brief")
    score_parser.add_argument("private_key", type=Path)
    score_parser.add_argument("responses_directory", type=Path)
    score_parser.add_argument(
        "--manifest", type=Path, help="verify against the original private manifest",
    )
    args = parser.parse_args()
    try:
        if args.command == "pack":
            result = pack(args.manifest, args.new_directory, args.seed)
        else:
            result = score(args.private_key, args.responses_directory, manifest_path=args.manifest)
    except (ValueError, OSError) as error:
        print(json.dumps({"error": str(error)}), file=sys.stderr)
        return 1
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
