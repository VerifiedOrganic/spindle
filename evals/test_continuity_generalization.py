"""Development-only, deterministic continuity checks through the MCP wire."""

import json
import os
from contextlib import contextmanager
from hashlib import sha256
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from continuity_recall import McpClient, resolve_binary
from continuity_scoring import _location, adverse, matches_position


FIXTURES = json.loads(Path(__file__).with_name("continuity_development.json").read_text(encoding="utf-8"))
RESULTS = Path(__file__).with_name("results") / "continuity_generalization_v1.json"
BOOK = 1


class DevelopmentInputs:
    """Fingerprint ordered tool inputs with references to their creating requests."""

    def __init__(self):
        self.calls = []
        self.origins = {}

    def tool(self, client, operation, arguments):
        normalized = dict(arguments)
        for field in ("project_id", "chapter_id", "character_id", "subject_id", "scene_id", "secret_of_fact_id"):
            if arguments.get(field) is not None:
                normalized[field] = self.origins[arguments[field]]
        secrecy = arguments.get("secrecy")
        if secrecy and "holder_ids" in secrecy:
            normalized["secrecy"] = {
                **secrecy,
                "holder_ids": [self.origins[holder] for holder in secrecy["holder_ids"]],
            }
        if operation == "register_canonical_fact" and arguments.get("subject_id") is not None:
            # The subject id also occurs inside this key. Leave other keys literal.
            prefix = f"{arguments['subject_id']}:"
            if arguments["key"].startswith(prefix):
                normalized["key"] = [normalized["subject_id"], arguments["key"][len(prefix):]]

        # Snapshot nested request values before sending them to the server.
        encoded = json.dumps([operation, normalized], ensure_ascii=False, sort_keys=True, separators=(",", ":"))
        self.calls.append(encoded)
        result = client.tool(operation, arguments)
        for field in ("project_id", "chapter_id", "character_id", "scene_id", "canonical_fact_id"):
            if result.get(field) is not None:
                self.origins.setdefault(result[field], {"$ref": [len(self.calls), field]})
        return result

    def fingerprint(self):
        encoded_calls = ",".join(self.calls)
        return sha256(f"[{encoded_calls}]".encode("utf-8")).hexdigest()


class DevelopmentProject:
    def __init__(self, client, binary, workspace):
        self.client = client
        self.binary = binary
        self.workspace = workspace
        self.tool_requests = 0
        self.reopened = False
        self.inputs = DevelopmentInputs()
        project = self.inputs.tool(client, "create_project", {
            "name": "Development continuity",
            "project_type": "novel",
            "genre": "mystery",
            "reader_contract": {"promise": "Events follow recorded constraints."},
        })
        self.id = project["project_id"]
        self.chapter_id = project["chapter_id"]

    def tool(self, operation, **arguments):
        return self.inputs.tool(self.client, operation, {"project_id": self.id, **arguments})

    def character(self, name, role="supporting"):
        return self.tool(
            "create_character", name=name, role=role, summary=f"{name} works at the relay.",
        )["character_id"]

    def scene(self, chapter, prose):
        chapter_id = self.chapter_id if chapter == 1 else self.tool(
            "create_chapter", book_number=BOOK, chapter_number=chapter,
        )["chapter_id"]
        return self.tool(
            "save_scene_draft", chapter_id=chapter_id, scene_order=1,
            full_text=prose, summary=prose, content_rating="General",
        )["scene_id"]

    def register_fact(self, fact_type, predicate, value, **kwargs):
        return self.tool(
            "register_canonical_fact", fact_type=fact_type,
            key=f"{kwargs.get('subject_id', fact_type)}:{predicate}",
            predicate=predicate, value_text=value, value_kind="text",
            scope="invariant", book_number=BOOK, chapter_number=1, **kwargs,
        )["canonical_fact_id"]

    def reveal(self, character, value, chapter, **kwargs):
        return self.tool(
            "record_knowledge", character_id=character, fact=value,
            learned_at={"book_number": BOOK, "chapter_number": chapter, "scene_order": 1},
            source_summary="The character read the label in private.", reader_visible=False, **kwargs,
        )["fact"]["knowledge_fact_id"]

    def close(self):
        self.tool_requests += self.client.next_id - 1
        self.client.close()
        self.client.proc.stdout.close()

    def issues(self, *checks, chapter=None):
        if not self.reopened:
            self.close()
            self.client = McpClient(self.binary, self.workspace)
            self.reopened = True
        scope = {"scope_type": "full"} if chapter is None else {
            "scope_type": "chapter_range",
            "start_book_number": BOOK, "end_book_number": BOOK,
            "start_chapter_number": chapter, "end_chapter_number": chapter,
            "scene_order": 1,
        }
        result = self.tool(
            "check_consistency", scope=scope, checks=list(checks), deep_check=False,
        )
        if result["status"] != "complete":
            raise AssertionError(result)
        return result["issues"]


class ContinuityGeneralization(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        receipt = json.loads(RESULTS.read_text(encoding="utf-8"))["development"]
        if receipt["input_fingerprint"] != "canonical-mcp-tools-v1":
            raise AssertionError("unsupported development input fingerprint")
        cls.expected_receipt = receipt["tests"]
        if set(cls.expected_receipt) != set(unittest.defaultTestLoader.getTestCaseNames(cls)):
            raise AssertionError("development methods differ from the versioned receipt")
        cls.binary = resolve_binary(os.environ.get("SPINDLE_EVAL_BINARY"), no_build=True)

    def setUp(self):
        expected = self.expected_receipt[self._testMethodName]
        self.expected_variants = expected["variants"]
        self.variant_count = 0
        self.assertEqual(len(self.expected_variants), expected["fresh_projects"])
        self.assertEqual(sum(case["requests"] for case in self.expected_variants), expected["requests"])

    def tearDown(self):
        self.assertEqual(
            self.variant_count, len(self.expected_variants), "ordered development variant count changed",
        )

    def assert_variant(self, ordinal, input_sha256, requests):
        label = f"{self._testMethodName} variant {ordinal}"
        self.assertLessEqual(ordinal, len(self.expected_variants), f"{label} has no versioned entry")
        expected = self.expected_variants[ordinal - 1]
        self.assertEqual(requests, expected["requests"], f"{label} request count changed")
        self.assertEqual(input_sha256, expected["input_sha256"], f"{label} input fingerprint changed")

    @contextmanager
    def project(self):
        # Each variant starts and reopens its own server. Release both before
        # the next subtest so a large matrix needs only one process at a time.
        self.variant_count += 1
        ordinal = self.variant_count
        with TemporaryDirectory(prefix="spindle-continuity-dev-") as directory:
            workspace = Path(directory)
            client = McpClient(self.binary, workspace)
            project = None
            try:
                project = DevelopmentProject(client, self.binary, workspace)
                yield project
            finally:
                if project is None:
                    client.close()
                    client.proc.stdout.close()
                else:
                    project.close()
                    input_sha256 = project.inputs.fingerprint()
                    if os.environ.get("SPINDLE_EVAL_TRACE_REQUESTS") == "1":
                        print(f"{self._testMethodName} tool requests: {project.tool_requests}")
                    if os.environ.get("SPINDLE_EVAL_TRACE_VARIANTS") == "1":
                        print(f"{self._testMethodName} variant {ordinal}: {input_sha256} {project.tool_requests}")
        self.assertEqual(len(project.inputs.calls), project.tool_requests, "unobserved development tool request")
        self.assert_variant(ordinal, input_sha256, project.tool_requests)

    def assert_localized(self, issues, kind, scene, chapter, *subjects):
        blocking = [issue for issue in issues if issue["severity"] in {"warning", "error"}]
        self.assertEqual(len(blocking), 1, issues)
        issue, = blocking
        self.assertEqual(issue["check_type"], kind, issue)
        self.assertTrue(adverse(issue), issue)
        self.assertTrue(matches_position(issue, scene_id=scene, chapter=chapter), issue)
        self.assertIn(scene, issue["entity_ids"], issue)
        for subject in subjects:
            self.assertIn(subject, issue["entity_ids"], issue)
        return issue

    def assert_clean(self, issues):
        self.assertEqual([issue for issue in issues if issue["severity"] in {"warning", "error"}], [])

    def test_secret_requires_access(self):
        spec = FIXTURES["secret"]
        variants = (
            ("early statement", spec["assertion"], 3, True),
            ("statement after reveal", spec["assertion"], 1, False),
            ("rumor question", spec["question"], 3, False),
            ("denial", spec["denial"], 3, False),
            ("holder speaks with outsider nearby", spec["bystander"], 3, False),
            ("separate affirmative sentence", spec["separate_statement"], 3, True),
            ("hypothetical speech tag", spec["hypothetical_tag"], 3, False),
            ("generic actor's question", spec["nonasserted_generic"], 3, False),
            ("announced statement", spec["announced"], 3, True),
            ("announced statement after reveal", spec["announced"], 1, False),
            ("announced denial", spec["announced_denial"], 3, False),
        )
        for label, text, reveal_chapter, violation in variants:
            with self.subTest(label=label), self.project() as project:
                holder = project.character(spec["holder"])
                speaker = project.character(spec["speaker"])
                canonical = project.register_fact(
                    "secret", "sealed_destination", spec["value"], secrecy={"holder_ids": [holder]},
                )
                project.scene(1, "The courier opened an envelope alone.")
                scene = project.scene(2, text)
                project.scene(3, "The courier took a second envelope downstairs.")
                project.reveal(speaker, spec["value"], reveal_chapter, secret_of_fact_id=canonical)
                issues = project.issues("secret_leak", chapter=2)
                if violation:
                    issue = self.assert_localized(issues, "secret_leak", scene, 2, speaker, canonical)
                    self.assertIn(spec["value"], issue["message"])
                else:
                    self.assert_clean(issues)

    def test_secret_speaker_tag_modifiers_preserve_attribution(self):
        spec = FIXTURES["secret_tags"]
        for label, reveal, expected in (
            ("simple", 3, True), ("manner", 3, True), ("manner", 1, False),
            ("manner_prefix", 3, True), ("inverted", 3, True),
            ("question", 3, False), ("different_speaker", 3, False),
            ("speculative", 3, False), ("speculative_prefix", 3, False),
            ("conditional_suffix", 3, False), ("independent_tail", 3, True),
            ("conditional_dash", 3, False), ("conditional_dash_bare", 3, False),
            ("conditional_proviso", 3, False), ("conditional_parenthesis", 3, False),
            ("conditional_future", 3, False), ("independent_dash", 3, True),
            ("actual_past", 3, True), ("actual_present", 3, True),
            ("independent_conditional_dash", 3, True), ("independent_conditional_parenthesis", 3, True),
            ("conditional_fragment", 3, False), ("independent_conditional_comma", 3, True),
            ("conditional_nominal_fragment", 3, False), ("conditional_without_boundary", 3, False),
            ("independent_conditional_new_subject", 3, True),
            ("conditional_retracts_dash", 3, False), ("conditional_retracts_parenthesis", 3, False),
            ("conditional_retracts_named_speaker", 3, False), ("independent_irregular_reaction", 3, True),
            ("conditional_retracts_words", 3, False),
            ("independent_porter_dash", 3, True), ("independent_porter_parenthesis", 3, True),
            ("independent_porter_parenthesis", 1, False), ("independent_guard_reaction", 3, True),
            ("independent_nurse_reaction", 3, True), ("uncertain_utterance_with_reaction", 3, False),
            ("uncertain_utterance_with_named_reaction", 3, False), ("hypothetical_quote_reaction", 3, False),
            ("contrastive_later_delivery", 3, True), ("contrastive_later_delivery", 1, False),
            ("stranger_observes", 3, True), ("stranger_observes", 1, False),
            ("stranger_observes_aside", 3, True), ("other_conditional_speaker", 3, True),
            ("other_conditional_speaker", 1, False), ("other_conditional_speaker_aside", 3, True),
            ("other_conditional_action", 3, True), ("same_conditional_speaker", 3, False),
        ):
            with self.subTest(case=label, reveal=reveal), self.project() as project:
                holder = project.character(spec["holder"])
                speaker = project.character(spec["speaker"])
                canonical = project.register_fact(
                    "secret", "sealed_route", spec["value"], secrecy={"holder_ids": [holder]},
                )
                project.scene(1, "Ewan lowered the ladder.")
                scene = project.scene(2, spec[label])
                project.scene(3, "Leda received a marked chart.")
                project.reveal(speaker, spec["value"], reveal, secret_of_fact_id=canonical)
                issues = project.issues("secret_leak", chapter=2)
                if expected:
                    issue = self.assert_localized(issues, "secret_leak", scene, 2, speaker, canonical)
                    self.assertEqual(issue["severity"], "warning", issue)
                    self.assertNotIn(holder, issue["entity_ids"])
                    self.assertIn(spec["value"], issue["message"])
                else:
                    self.assert_clean(issues)

    def test_secret_attribution_across_scopes(self):
        secret_text = "The river key lies under the slate step"
        tag = f'“{secret_text},” Leda quietly said'
        speaker_role = "Leda was the only recently promoted porter in the hall. "
        other_role = "Ewan was the only recently promoted porter in the hall. "
        observer_role = "Jonas was the recently promoted porter in the hall. "
        reply = (
            "Leda had memorized one reply for the visitor and agreed to use it "
            "only if the visitor knocked twice. "
        )
        equipment = "The camera was disconnected. Ewan and the security guard waited by the porch. "
        recorder = "A disconnected tape recorder lay on the shelf. "
        microphone = "A disconnected microphone lay on the shelf. "
        film = (
            "Ewan operated the projector. Leda was the only porter by the arch, "
            "while Ewan was a porter in "
        )
        test_setup = "Ewan was testing his microphone. Leda was waiting by the latch. "
        rope = "A rope pulled the latch. Leda had rehearsed pulling it yesterday. "
        sign = "The sign bore the words KEEP CLOSED. "
        role_speaks = "if the recently promoted porter whispered, Jonas did not blink"
        observed = "if Ewan heard her, "
        same_porter = observed + "that same porter did not see Jonas"
        camera = observed + "the security camera saw nothing"
        answer = "if she answered the door "
        look = ", Jonas did not look up"
        test_means = answer + "at the sound of Ewan testing the microphone by "
        test_speech = test_means + "saying his own name" + look
        rehearsed = answer + "using the line she had rehearsed "
        concurrent = answer + "by lifting the latch while repeating "
        definite = concurrent + "the reply" + look

        cases = (
            ("subject-mis-split", speaker_role, role_speaks, False, 3),
            ("subject-exact-name", speaker_role, "if Leda whispered, Jonas did not blink", False, 3),
            ("subject-auxiliary", speaker_role,
             "if the recently promoted porter did whisper, Jonas did not blink", False, 3),
            ("subject-distinct", other_role, role_speaks, True, 3),
            ("reaction-role", observer_role,
             observed + "the recently promoted porter flinched", True, 3),
            ("reaction-role-auxiliary", observer_role,
             observed + "the recently promoted porter did flinch", True, 3),
            ("reaction-role-name", observer_role, observed + "Jonas flinched", True, 3),
            ("reaction-inanimate-saw", equipment, camera, False, 3),
            ("reaction-human-saw", equipment, observed + "the security guard saw nothing", True, 3),
            ("reaction-inanimate-heard", recorder, observed + "the tape recorder heard nothing", False, 3),
            ("reaction-microphone-heard", microphone, observed + "the microphone heard nothing", False, 3),
            ("reaction-inanimate-known", equipment, camera, False, 1),
            ("delivery-embedded-agent", test_setup, test_speech, True, 3),
            ("delivery-embedded-physical", test_setup, test_means + "tapping its grille" + look, True, 3),
            ("delivery-own-speech", test_setup, answer + "at noon by saying those exact words" + look, False, 3),
            ("delivery-embedded-known", test_setup, test_speech, False, 1),
            ("spoken-line-yesterday", reply, rehearsed + "yesterday" + look, False, 3),
            ("spoken-line-recipient", reply, rehearsed + "for the visitor" + look, False, 3),
            ("spoken-line-ordinary-time", reply, rehearsed + "at dawn" + look, False, 3),
            ("physical-line-yesterday", rope, rehearsed + "pulling yesterday" + look, True, 3),
            ("concurrent-definite", reply, definite, False, 3),
            ("concurrent-deictic", reply, concurrent + "that reply" + look, False, 3),
            ("concurrent-definite-linked", reply, concurrent + "the reply she had rehearsed" + look, False, 3),
            ("concurrent-distinct", sign, concurrent + "the words KEEP CLOSED" + look, True, 3),
            ("concurrent-definite-known", reply, definite, False, 1),
            ("role-film-gap-irregular", film + "the film they chose. ", same_porter, False, 3),
            ("role-film-gap-irregular-two", film + "the film Leda cut. ", same_porter, False, 3),
            ("role-film-perfect", film + "the film they had chosen. ", same_porter, False, 3),
            ("role-real-venue", film + "the Film Studio on the east side of the lot. ", same_porter, True, 3),
            ("role-film-explicit-actor", film + "the film they chose. ",
             observed + "Leda did not see Jonas", False, 3),
        )
        for case, context, tail, expected, reveal in cases:
            for form, ending in (("dash", f"—{tail}."), ("parentheses", f" ({tail}).")):
                with self.subTest(case=case, form=form, reveal=reveal), self.project() as project:
                    speaker = project.character("Leda Mattan")
                    holder = project.character("Ewan Torr")
                    bystander = project.character("Jonas Pell")
                    project.scene(1, "Leda polished her lamp, and Ewan brushed his coat.")
                    scene = project.scene(2, context + tag + ending)
                    project.scene(3, "Leda inspected the panel in private.")
                    canonical = project.register_fact(
                        "secret", "sealed_route", secret_text, secrecy={"holder_ids": [holder]},
                    )
                    project.reveal(speaker, secret_text, reveal, secret_of_fact_id=canonical)
                    for scope, chapter in (("chapter", 2), ("full", None)):
                        with self.subTest(scope=scope):
                            issues = project.issues("secret_leak", chapter=chapter)
                            if expected:
                                issue = self.assert_localized(
                                    issues, "secret_leak", scene, 2, speaker, canonical,
                                )
                                self.assertEqual(issue["severity"], "warning", issue)
                                self.assertEqual(
                                    _location(issue),
                                    dict(scene_id=scene, book_number=BOOK, chapter_number=2, scene_order=1),
                                    issue,
                                )
                                self.assertCountEqual(issue["entity_ids"], (scene, speaker, canonical))
                                self.assertNotIn(holder, issue["entity_ids"])
                                self.assertNotIn(bystander, issue["entity_ids"])
                                self.assertIn("Leda Mattan speaks secret fact", issue["message"])
                                self.assertIn(secret_text, issue["message"])
                                self.assertIn(
                                    "no recorded reveal to Leda Mattan before this scene",
                                    issue["message"],
                                )
                            else:
                                self.assert_clean(issues)

    def test_quantity_requires_funds(self):
        spec = FIXTURES["quantity"]
        variants = (
            ("overdraw", spec["actual"], False, True),
            ("replenished", spec["actual"], True, False),
            ("conditional", spec["hypothetical"], False, False),
            ("trailing conditional", spec["conditional_tail"], False, False),
            ("restrictive trailing conditional", spec["restrictive_tail"], False, False),
            ("question", spec["question"], False, False),
            ("non-numeric payment", spec["uncounted"], False, False),
            ("different spender", spec["other_spender"], False, False),
            ("untracked replenishment in the same scene", f'{spec["replenishment"]} {spec["actual"]}', False, False),
            ("coordinated spend", spec["coordinated_spend"], False, True),
        )
        for label, text, replenished, violation in variants:
            with self.subTest(label=label), self.project() as project:
                spender = project.character(spec["spender"])
                project.character("Kye Torr")
                initial = project.scene(1, "Jessa put two tokens in her coat pocket.")
                prior = project.scene(2, spec["replenishment"] if replenished else "Jessa reset the shutter.")
                scene = project.scene(3, text)
                stamps = [(1, initial, spec["initial_balance"])]
                if replenished:
                    stamps.append((2, prior, spec["replenished_balance"]))
                for chapter, scene_id, amount in stamps:
                    state_id = project.tool(
                        "commit_quantity_state", subject_table="character", subject_id=spender,
                        measure=spec["measure"], book_number=BOOK, chapter_number=chapter,
                        scene_order=1, scene_id=scene_id, state={"amount": amount, "unit": spec["unit"]},
                    )["quantity_state_id"]
                issues = project.issues("quantity_drift", "affordability", chapter=3)
                if violation:
                    issue = self.assert_localized(issues, "quantity_drift", scene, 3, spender, state_id)
                    self.assertIn(spec["measure"], issue["message"])
                    self.assertIn(spec["unit"], issue["message"])
                    evidence = issue["evidence"]
                    self.assertEqual(evidence["scene_id"], scene)
                    self.assertEqual(evidence["exact_quote"], "Jessa paid three tokens")
                    span = text.encode()[evidence["start_byte"]:evidence["end_byte"]]
                    self.assertEqual(span.decode(), evidence["exact_quote"])
                else:
                    self.assert_clean(issues)

    def test_marked_flashback_is_not_a_rewind(self):
        spec = FIXTURES["chronology"]
        for mode, warning in (("linear", True), ("flashback", False)):
            with self.subTest(mode=mode), self.project() as project:
                project.tool("set_project_calendar", calendar={
                    "days_per_week": 7, "hours_per_day": 24,
                    "days_per_year": 360, "epoch_label": "River Year",
                })
                before = project.scene(1, spec["before"])
                after = project.scene(2, spec["after"])
                for scene, day, temporal_mode in (
                    (before, spec["before_day"], "linear"), (after, spec["after_day"], mode),
                ):
                    project.tool(
                        "set_scene_clock", scene_id=scene, clock={"day_index": day},
                        temporal_mode=temporal_mode, thread_key=spec["thread"],
                    )
                for chapter in (None, 2):
                    with self.subTest(chapter=chapter):
                        issues = project.issues("chronology", chapter=chapter)
                        if warning:
                            issue = self.assert_localized(issues, "chronology", after, 2, before)
                            self.assertEqual(issue["entity_ids"], [before, after])
                            self.assertIn("day 4", issue["message"])
                            self.assertIn(spec["thread"], issue["message"])
                        else:
                            self.assert_clean(issues)
                self.assert_clean(project.issues("chronology", chapter=1))

    def test_knowledge_is_actor_specific(self):
        spec = FIXTURES["knowledge"]
        variants = (
            ("premature speaker", spec["learner_assertion"], 3, True),
            ("already learned", spec["learner_assertion"], 1, False),
            ("authorized speaker and unknowing bystander", spec["witness_assertion"], 3, False),
            ("question", spec["learner_question"], 3, False),
            ("witness's narrated knowledge", spec["witness_narrates"], 3, False),
            ("learner's narrated knowledge", spec["learner_narrates"], 3, True),
            ("affirmation before a dependent contrast", spec["preserved_supplement"], 3, True),
            ("present-tense tag", spec["present_tense_tag"], 3, True),
            ("explicit sung statement", spec["sung_statement"], 3, True),
            ("one foreground actor for the tag", spec["bound_pronoun"], 3, True),
            ("two candidates for the speech pronoun", spec["ambiguous_pronoun"], 3, False),
            ("nominal topic without a claim", spec["bare_subject"], 3, False),
            ("same actor in coordinated predicate", spec["coordinated_predicate"], 3, True),
            ("different actor in coordinated clause", spec["coordinated_other_actor"], 3, False),
        )
        for label, text, reveal_chapter, violation in variants:
            with self.subTest(label=label), self.project() as project:
                learner = project.character(spec["learner"])
                witness = project.character(spec["witness"])
                project.scene(1, "A sealed label lay beneath the workbench.")
                scene = project.scene(2, text)
                project.scene(3, "Tavi lifted the cover in the empty shop.")
                project.reveal(witness, spec["fact"], 1)
                acquisition = project.reveal(learner, spec["fact"], reveal_chapter)
                issues = project.issues("knowledge_timing", chapter=2)
                if violation:
                    issue = self.assert_localized(issues, "knowledge_timing", scene, 2, learner, acquisition)
                    self.assertNotIn(witness, issue["entity_ids"])
                    self.assertIn("book 1 chapter 3", issue["message"])
                    self.assertIn(spec["fact"], issue["message"].lower())
                else:
                    self.assert_clean(issues)

    def test_knowledge_assertion_can_contain_a_modal_proposition(self):
        spec = FIXTURES["modal_knowledge"]
        for label, fact, violation in (
            ("assertion", spec["fact"], True),
            ("hypothetical", spec["fact"], False),
            ("denial", spec["fact"], False),
            ("negative_proposition", spec["negative_fact"], True),
        ):
            with self.subTest(case=label), self.project() as project:
                learner = project.character(spec["learner"])
                scene = project.scene(1, spec[label])
                project.scene(2, "Solenne read the instrument.")
                acquisition = project.reveal(learner, fact, 2)
                issues = project.issues("knowledge_timing", chapter=1)
                if violation:
                    issue = self.assert_localized(issues, "knowledge_timing", scene, 1, learner, acquisition)
                    self.assertIn("book 1 chapter 2", issue["message"])
                    self.assertIn(fact, issue["message"])
                else:
                    self.assert_clean(issues)

    def assert_knowledge_scope_case(self, spec, label, reveal, expected):
        with self.project() as project:
            learner = project.character(spec["learner"])
            witness = project.character(spec["witness"])
            project.character("Jonas Pell")
            project.scene(1, "Ewan adjusted a bolt on the housing.")
            scene = project.scene(2, spec[label])
            project.scene(3, "Leda read a slip of paper in private.")
            project.reveal(witness, spec["fact"], 1)
            fact = project.reveal(learner, spec["fact"], reveal)
            for check in ("knowledge_timing", "retcon_reachability"):
                with self.subTest(check=check):
                    issues = project.issues(check, chapter=2)
                    if expected:
                        subjects = [learner, fact] if check == "knowledge_timing" else [learner]
                        issue = self.assert_localized(issues, check, scene, 2, *subjects)
                        self.assertEqual(issue["severity"], "warning", issue)
                        self.assertNotIn(witness, issue["entity_ids"])
                        self.assertIn("book 1 chapter 3", issue["message"])
                        self.assertIn(spec["fact"], issue["message"])
                    else:
                        self.assert_clean(issues)

    def test_knowledge_dialogue_can_assert_negative_propositions(self):
        spec = FIXTURES["scoped_proposition"]
        for case, reveal, expected in (
            ("spoken", 3, True), ("spoken", 1, False),
            ("spoken_question", 3, False), ("narrated", 3, True),
            ("skeptical", 3, False), ("curly_skeptical", 3, False),
            ("hypothetical", 3, False), ("tentative", 3, False),
        ):
            with self.subTest(case=case, reveal=reveal):
                self.assert_knowledge_scope_case(spec, case, reveal, expected)

    def test_knowledge_content_belongs_to_its_own_clause(self):
        spec = FIXTURES["coordinated_proposition"]
        for case, expected in (
            ("lead_actor", True), ("wrong_actor", False), ("wrong_actor_no_comma", False),
            ("wrong_actor_after_semicolon", False), ("right_actor_later", True),
            ("shared_subject", True), ("indirect_report", True), ("other_indirect_report", False),
            ("embedded_subject", True), ("embedded_conjunction", True),
            ("untracked_speaker", False), ("indefinite_speaker", False),
            ("ambiguous_indirect_report", False),
            ("dependent_actor", False), ("exact_compound", True),
            ("concurrent_other_actor", False), ("consecutive_other_actor", False),
        ):
            with self.subTest(case=case):
                actual = spec | {"fact": spec["compound_fact"]} if case == "exact_compound" else spec
                self.assert_knowledge_scope_case(actual, case, 3, expected)

    def test_knowledge_polarity_stays_in_the_governing_clause(self):
        spec = FIXTURES["coordinated_proposition"]
        for case, expected in (
            ("later_hedge", True), ("following_sentence_hedge", True), ("earlier_hedge", True),
            ("unregistered_hedge", True), ("governing_hedge", False),
            ("shared_condition", False), ("shared_frame", False),
            ("rumor_frame", False), ("witness_frame", True),
            ("dream_complement", False), ("ordinary_coordination", True),
            ("compound_with_introduction", True),
            ("rumor_relative", True), ("rumor_relative_semicolon", True),
            ("dream_relative", True), ("dream_relative_semicolon", True),
            ("witness_relative_negative", True), ("witness_relative_affirmative", True),
            ("witness_relative_direct_report", True), ("rumor_relative_direct_report", False),
            ("rumor_that_clause", False),
            ("rumor_that_clause_with_modified_subject", False),
            ("witness_unconfirmed_events", False), ("witness_confirmed_events", True),
            ("witness_unverified_report", False), ("witness_verified_report", True),
            ("witness_unchecked_detail", True), ("witness_unchecked_unrelated_fact", True),
            ("witness_unchecked_other_words", True),
            ("witness_unchecked_other_account", True), ("witness_disbelieves_events", False),
            ("witness_uncertain_first_event_only", True),
            ("witness_does_not_know_the_underlying_fact", True),
            ("witness_uncertain_other_actors_speech", True), ("witness_uncertain_learners_speech", False),
            ("witness_doubts_specific_report", False),
            ("dream_gerund_subject", False), ("dream_relative_woke", True),
            ("dream_temporal_complement", False), ("dream_relative_perfect", True),
            ("dream_relative_named_object", True), ("dream_adverb_opening", False),
            ("ordinary_gerund_subject", True),
            ("witness_doubts_truth", True), ("witness_doubts_accuracy", True),
            ("witness_doubts_speech", False), ("witness_doubts_content", True),
            ("prior_claim_doubted", True), ("prior_claim_speech_doubted", False),
            ("dream_relative_kept", True), ("dream_relative_kept_semicolon", True),
            ("rumor_relative_put", True), ("dream_modified_subject", False),
            ("real_modified_subject", True), ("dream_named_subject", False),
        ):
            with self.subTest(case=case):
                actual = spec | {"fact": spec[f"{case}_fact"]} if case == "compound_with_introduction" else spec
                self.assert_knowledge_scope_case(actual, case, 3, expected)

    def test_knowledge_heard_pronoun_requires_an_unambiguous_antecedent(self):
        spec = FIXTURES["coordinated_proposition"]
        for case, reveal, expected in (
            ("named_foreground", 3, True), ("named_foreground", 1, False),
            ("unregistered_antecedent", 3, False), ("unregistered_name", 3, False),
            ("unregistered_possessive", 3, False),
            ("explicit_other_antecedent", 3, False),
            ("possessed_object_part", 3, True), ("possessed_object_part", 1, False),
            ("possessed_object_variant", 3, True), ("person_nested_in_possessive", 3, False),
            ("competing_friend_handling", 3, False), ("competing_patient_handling", 3, False),
            ("competing_possessor_handling", 3, False), ("explicit_own_garment", 3, True),
            ("competing_direct_object", 3, False),
            ("garment_removed", 3, True), ("garment_removed", 1, False),
            ("garment_examined", 3, True), ("garment_particle", 3, True),
            ("garment_predicate_adverb", 3, True),
            ("garment_recipient", 3, False), ("garment_embedded_action", 3, False),
            ("garment_competing_owner", 3, False), ("garment_mismatched_possessive", 3, False),
            ("garment_two_modifiers", 3, True), ("garment_two_modifiers", 1, False),
            ("garment_one_modifier", 3, True), ("garment_part_two_modifiers", 3, True),
            ("garment_part_one_modifier", 3, True), ("ambiguous_recipient", 3, False),
            ("explicit_recipient", 3, False), ("explicit_possessor", 3, True),
        ):
            with self.subTest(case=case):
                self.assert_knowledge_scope_case(spec, case, reveal, expected)

    def test_same_canon_does_not_make_a_bystander_the_actor(self):
        spec = FIXTURES["handedness"]
        for label, expected_actor in (
            ("assertion", "actor"), ("compatible", None), ("fronted_bystander", None),
            ("possessive", "actor"), ("first_person", "bystander"),
        ):
            text = spec[label]
            with self.subTest(text=text), self.project() as project:
                actors = {
                    key: project.character(spec[key], role="protagonist" if key == "bystander" else "supporting")
                    for key in ("actor", "bystander")
                }
                facts = {
                    key: project.register_fact(
                        "attribute", "handedness", spec["value"], subject_table="character", subject_id=actor,
                    )
                    for key, actor in actors.items()
                }
                scene = project.scene(2, text)
                issues = project.issues("canonical_fact_prose_drift", chapter=2)
                if expected_actor:
                    issue = self.assert_localized(
                        issues, "canonical_fact_prose_drift", scene, 2, actors[expected_actor], facts[expected_actor],
                    )
                    other = "bystander" if expected_actor == "actor" else "actor"
                    self.assertNotIn(actors[other], issue["entity_ids"])
                    self.assertNotIn(facts[other], issue["entity_ids"])
                else:
                    self.assert_clean(issues)
