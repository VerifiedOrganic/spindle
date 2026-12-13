"""Evidence matching shared by the deterministic continuity corpora."""

from __future__ import annotations

from contextvars import ContextVar
import re
from typing import Any, Callable, Iterable

# The frozen fourth corpus imports the shared scorer directly, including when
# continuity_recall is the __main__ module. Scope historical comparisons to
# the calling context without modifying the frozen runner or corpus bytes.
CURRENT = "localized-v2"
LEGACY = "legacy-v1"
scorer = ContextVar("continuity_scorer", default=CURRENT)

_POSITION = re.compile(
    r"^\s*(?P<wrapped>scene\s*\(\s*)?(?:book\s+(?P<book>\d+)\b[,\s]+)?"
    r"chapter\s+(?P<chapter>\d+)\b(?:[,\s]+scene\s+(?P<order>\d+)\b)?"
    r"(?(wrapped)\s*\))"
    r"(?=\s*(?::|$)|\s+(?:includes\s+'.+?'\s+acting\s+after\s+status"
    r"|shows?\s+(?:no\s+)?(?:conflicts?|contradictions?|violations?)"
    r"|contradicts?|conflicts?|violates?"
    r"|(?:does|did|do)(?:\s+not|n['’]t)\s+(?:conflict|contradict|violate|leak)"
    r"|(?:is|are|was|were)(?:n['’]t)?\s+(?:not\s+)?(?:consistent|compatible))\b)", re.I
)
_SCENE_HEADER = re.compile(r"^\s*(scene:[\w-]+)\s*:")
_DENIAL = re.compile(
    r"\b(?:no\s+(?:evidence\s+of\s+(?:a\s+)?)?(?:conflict|violation|contradiction|drift|leak)s?"
    r"|(?:does|do|did)(?:\s+not|n['’]t)\s+(?:conflict|contradict|violate|leak))\b", re.I
)
_COMPATIBILITY = re.compile(r"\b(?:consistent|compatible)\s+with\b", re.I)
_INCOMPATIBILITY = re.compile(
    r"\b(?:is|are|was|were)(?:\s+not|n['’]t)\s+(?:consistent|compatible)\s+with\b", re.I
)
_PROSE_SUFFIX = {
    "canonical_fact_prose_drift": " (prose says ",
    "knowledge_timing": " (paraphrased: ",
    "retcon_reachability": " (paraphrased: ",
}
_POSITION_FIELDS = ("book_number", "chapter_number", "scene_order")
_QUANTITY_CHECKS = {"quantity_drift", "affordability"}


def split_finding_message(issue: dict[str, Any]) -> tuple[str, str]:
    """Separate the diagnostic from its appended prose in supported report formats."""
    message = issue.get("message", "")
    if marker := _PROSE_SUFFIX.get(issue.get("check_type")):
        diagnostic, _, prose = message.partition(marker)
        return diagnostic, prose
    return message, ""


def adverse(issue: dict[str, Any]) -> bool:
    """Use a structured verdict when supplied and otherwise read the diagnostic."""
    if issue.get("severity", "warning") not in {"error", "warning"} or issue.get("negated"):
        return False
    if issue.get("verdict") is not None:
        return issue["verdict"] == "contradiction"
    message, _ = split_finding_message(issue)
    return not _DENIAL.search(message) and (
        not _COMPATIBILITY.search(message) or bool(_INCOMPATIBILITY.search(message))
    )


def contains_token(text: str, token: str) -> bool:
    return bool(token and re.search(r"(?<!\w)" + re.escape(token) + r"(?!\w)", text, re.I))


def matches_subject(issue: dict[str, Any], tokens: Iterable[str]) -> bool:
    evidence = issue.get("evidence") or {}
    return any(
        token in issue.get("entity_ids", [])
        or contains_token(issue.get("message", ""), token)
        or contains_token(evidence.get("exact_quote", ""), token)
        for token in tokens
    )


def _locations(issue: dict[str, Any]) -> list[dict[str, Any]]:
    return [part for part in (issue, issue.get("position"), issue.get("evidence"))
            if isinstance(part, dict)]


def _scene_references(issue: dict[str, Any]) -> list[str]:
    references = [value for value in issue.get("entity_ids", []) if value.startswith("scene:")]
    # Chronology reports [predecessor, scene moving backwards].
    if issue.get("check_type") == "chronology" and len(references) == 2:
        return references[1:]
    return references


def _location(issue: dict[str, Any]) -> dict[str, str | int] | None:
    """Combine structured and recognized text location slots, rejecting conflicts."""
    message = issue.get("message", "")
    parts = _locations(issue)
    parts.extend({"scene_id": scene} for scene in _scene_references(issue))
    if header := _SCENE_HEADER.match(message):
        parts.append({"scene_id": header[1]})
    if prefix := _POSITION.match(message):
        parts.append({field: int(value) for field, group in zip(
            _POSITION_FIELDS, ("book", "chapter", "order"), strict=True
        ) if (value := prefix[group]) is not None})

    location: dict[str, str | int] = {}
    for part in parts:
        for field in (*_POSITION_FIELDS, "scene_id"):
            value = part.get(field)
            if value is None or (field == "scene_id" and value == ""):
                continue
            if field == "scene_id":
                if not isinstance(value, str):
                    return None
            elif type(value) is not int or value < 1:
                return None
            if field in location and location[field] != value:
                return None
            location[field] = value
    return location


def has_location(issue: dict[str, Any]) -> bool:
    location = _location(issue)
    return bool(location and ("scene_id" in location or "chapter_number" in location))


def matches_position(issue: dict[str, Any], *, scene_id: str | None,
                     chapter: int | None, book: int = 1, order: int = 1) -> bool:
    """Match exact IDs or an explicit chapter slot and its available coordinates."""
    location = _location(issue)
    if not location:
        return False
    expected = dict(scene_id=scene_id, book_number=book, chapter_number=chapter, scene_order=order)
    if any(expected[field] is not None and value != expected[field]
           for field, value in location.items()):
        return False
    return bool((scene_id is not None and "scene_id" in location)
                or (chapter is not None and "chapter_number" in location))


def unlocated_quantity_findings(issues: Iterable[dict[str, Any]]) -> int:
    return sum(issue.get("check_type") in _QUANTITY_CHECKS and adverse(issue)
               and not has_location(issue) for issue in issues)


def _finding_identity(issue: dict[str, Any]) -> tuple[Any, ...]:
    evidence = issue.get("evidence") or {}
    start, end = evidence.get("start_byte"), evidence.get("end_byte")
    if (evidence.get("scene_id") and type(start) is int and type(end) is int
            and 0 <= start < end):
        # Display text, severity, check type and quotes can vary for one span.
        return ("span", evidence["scene_id"], evidence.get("scene_sha256"), start, end)

    # Keep ordered chronology positions even though subject IDs are unordered.
    location = _location(issue)
    coordinates = tuple(sorted(location.items())) if location is not None else None
    return ("diagnostic", issue.get("check_type"), issue.get("message"),
            frozenset(issue.get("entity_ids", [])), coordinates)


def _group_findings(issues: list[dict[str, Any]]) -> list[list[dict[str, Any]]]:
    identities = [_finding_identity(issue) for issue in issues]
    exact_aliases = {}
    knowledge_aliases: dict[tuple[Any, ...], set[tuple[Any, ...]]] = {}
    for identity in identities:
        kind, check, message, entities, coordinates = identity
        if kind != "diagnostic" or check not in {"dead_character_acting", "knowledge_timing"}:
            continue
        exact_aliases.setdefault((kind, "retcon_reachability", message, entities, coordinates), identity)
        if check == "knowledge_timing":
            unqualified = frozenset(e for e in entities if not e.startswith("knowledge_fact:"))
            if unqualified != entities:
                key = (kind, "knowledge_timing", message, unqualified, coordinates)
                knowledge_aliases.setdefault(key, set()).add(identity)

    groups: dict[tuple[Any, ...], list[dict[str, Any]]] = {}
    for identity, issue in zip(identities, issues, strict=True):
        kind, check, message, entities, coordinates = identity
        group = exact_aliases.get(identity, identity)
        if kind == "diagnostic" and check in {"knowledge_timing", "retcon_reachability"}:
            key = (kind, "knowledge_timing", message, entities, coordinates)
            if compatible := knowledge_aliases.get(key):
                # An unqualified copy cannot distinguish multiple exact facts.
                # Keep their typed rows and give the ambiguous copy no credit.
                if len(compatible) > 1:
                    continue
                group = next(iter(compatible))
        groups.setdefault(group, []).append(issue)
    return list(groups.values())


def assign_findings(issues: list[dict[str, Any]], plants: list[Any],
                    matches: Callable[[dict[str, Any], Any], bool]) -> list[list[dict[str, Any]]]:
    """Maximum one-to-one matching, retaining additional evidence on its first eligible plant."""
    if scorer.get() == LEGACY:
        return [[issue for issue in issues if matches(issue, plant)] for plant in plants]

    groups = _group_findings(issues)
    candidates: list[dict[int, dict[str, Any]]] = []
    for plant in plants:
        eligible = {}
        for i, variants in enumerate(groups):
            if hit := next((row for row in variants if matches(row, plant)), None):
                eligible[i] = hit
        candidates.append(eligible)
    owner: dict[int, int] = {}

    def allocate(plant: int, visited: set[int]) -> bool:
        for i in candidates[plant]:
            if i in visited:
                continue
            visited.add(i)
            if i not in owner or allocate(owner[i], visited):
                owner[i] = plant
                return True
        return False

    for p in range(len(plants)):
        allocate(p, set())
    for p, eligible in enumerate(candidates):
        for i in eligible:
            owner.setdefault(i, p)
    result: list[list[dict[str, Any]]] = [[] for _ in plants]
    for i, p in owner.items():
        result[p].append(candidates[p][i])
    return result
