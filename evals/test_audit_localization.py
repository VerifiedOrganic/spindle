"""Place this test beside continuity_recall.py and run with unittest discovery."""
from dataclasses import replace
import unittest

from continuity_held_out_2 import SALT_CHAPTERS, _aggregate_scores, _score
from continuity_scoring import has_location
from continuity_recall import PlantedContradiction, issue_matches_contradiction, score_manuscript

class TestLocalization(unittest.TestCase):
    def test_chapter_one_does_not_match_ten(self):
        plant = PlantedContradiction("c", "character_attribute", "direct", 1,
            "A chapter one conflict", ("canonical_fact_prose_drift",), ("amber",))
        def issue(n):
            return {"check_type":"canonical_fact_prose_drift", "message":f"chapter {n} contradicts amber"}
        self.assertTrue(issue_matches_contradiction(issue(1), plant))
        self.assertFalse(issue_matches_contradiction(issue(10), plant))

    def test_quantity_hit_must_be_local_to_the_plant(self):
        plant = PlantedContradiction("q", "quantity_affordability", "direct", 2,
            "A second chapter payment", ("quantity_drift",), ("scene:second", "coins"))
        hit = {"check_type":"quantity_drift", "message":"chapter 9, 30 coins", "entity_ids":["scene:ninth"]}
        self.assertFalse(issue_matches_contradiction(hit, plant))

    def test_only_the_exact_location_can_match(self):
        plant = PlantedContradiction("c", "character_attribute", "direct", 2,
            "Wrong colour", ("drift",), ("amber", "scene:two"))
        hit = {"check_type": "drift", "message": "chapter 2 contradicts amber"}
        for other in [
            {"message": "chapter 20 contradicts amber"},
            {"message": "chapter 2 and chapter 20 contradict amber"},
            {"message": "the same amber name appears again"},
            {"message": "book 2 chapter 2 scene 1 contradicts amber"},
            {"message": "book 1 chapter 2 scene 10 contradicts amber"},
            {"message": "chapter 2 contradicts ambergris"},
            {"message": "chapter 2 shows no conflict with amber"},
            {"entity_ids": ["scene:two-more"]},
            {"entity_ids": ["scene:two", "scene:other"]},
            {"scene_id": "scene:other", "entity_ids": ["scene:two"]},
            {"evidence": {"scene_id": "scene:other"}},
            {"book_number": 2},
            {"chapter_number": 20},
            {"scene_order": 2},
            {"severity": "info"},
            {"verdict": "compatible"},
        ]:
            with self.subTest(other=other):
                self.assertFalse(issue_matches_contradiction(hit | other, plant))
        for location in [
            {"scene_id": "scene:two"},
            {"evidence": {"scene_id": "scene:two"}},
            {"chapter_number": 2},
            {"position": {"book_number": 1, "chapter_number": 2, "scene_order": 1}},
            {"entity_ids": ["scene:two"]},
        ]:
            with self.subTest(location=location):
                self.assertTrue(issue_matches_contradiction(
                    hit | {"message": "conflicts with amber"} | location, plant))

    def test_one_finding_cannot_credit_two_plants(self):
        plants = [
            PlantedContradiction(str(i), "character_attribute", "direct", 2, "A conflict",
                                 ("drift",), ("amber", "scene:two"))
            for i in range(2)
        ]
        issue = {"check_type": "drift", "message": "chapter 2 contradicts amber",
                 "entity_ids": ["scene:two"]}
        def detected(*issues):
            return score_manuscript("m", 20, [], list(issues), plants)["detected_total"]
        self.assertEqual(detected(issue), 1)
        self.assertEqual(detected(issue, dict(issue)), 1)
        self.assertEqual(detected(*[
            issue | {"evidence": {"scene_id": "scene:two", "start_byte": offset, "end_byte": offset + 5}}
            for offset in [0, 17]
        ]), 2)

    def test_quantity_without_location_has_separate_evidence(self):
        plant = PlantedContradiction("q", "quantity_affordability", "direct", 2,
            "A payment", ("quantity_drift",), ("coins", "scene:two"))
        issue = {"check_type": "quantity_drift", "message": "coins jumped"}
        result = score_manuscript("m", 2, [], [issue], [plant])
        self.assertEqual(result["detected_total"], 0)
        self.assertEqual(result["unlocated_quantity_findings"], 1)
        self.assertTrue(issue_matches_contradiction(issue | {"scene_id": "scene:two"}, plant))

    def test_second_set_rejects_wrong_scene_even_for_verbatim_keyword(self):
        plant = {"type": "secret_leak", "keyword": "silver", "scene_id": "scene:two"}
        hit = {"severity": "warning", "check_type": "secret_leak",
               "message": "reveals silver", "entity_ids": ["scene:other"]}
        self.assertEqual(_score([hit], [plant])["localized_detected"], 0)
        here = hit | {"entity_ids": ["scene:two"]}
        self.assertEqual(_score([here], [plant, dict(plant)])["localized_detected"], 1)

    def test_third_set_type_presence_obeys_the_location(self):
        from continuity_held_out_3 import _issue_at_plant_scene
        plant = PlantedContradiction("p", "character_attribute", "direct", 1,
                                    "Wrong color", ("drift",), ("amber", "scene:one"))
        hit = {"check_type": "drift", "message": "chapter 10 contradicts amber"}
        self.assertFalse(_issue_at_plant_scene(hit, plant, "scene:one"))
        self.assertTrue(_issue_at_plant_scene(hit | {"chapter_number": 1,
                        "message": "wrong colour"}, plant, "scene:one"))

    def test_v1_is_explicit_and_scoped_to_one_comparison(self):
        from continuity_scoring import LEGACY, scorer
        plant = PlantedContradiction("c", "character_attribute", "direct", 1, "A conflict",
                                     ("drift",), ("amber",))
        hit = {"check_type": "drift", "message": "chapter 10 contradicts amber"}
        previous = scorer.set(LEGACY)
        try:
            self.assertTrue(issue_matches_contradiction(hit, plant))
        finally:
            scorer.reset(previous)
        self.assertFalse(issue_matches_contradiction(hit, plant))

    def test_chronology_pair_locates_the_rewind_not_its_predecessor(self):
        plant = PlantedContradiction("c", "timeline_chronology_rewind", "direct", 8,
            "clock moved backwards", ("chronology",), ("earlier", "scene:now"))
        issue = {"check_type": "chronology", "message": "set earlier in story time",
                 "entity_ids": ["scene:previous", "scene:now"]}
        self.assertTrue(issue_matches_contradiction(issue, plant))
        previous = replace(plant, chapter_number=7, match_tokens=("earlier", "scene:previous"))
        self.assertFalse(issue_matches_contradiction(issue, previous))
        self.assertFalse(issue_matches_contradiction(issue | {"scene_id": "scene:previous"}, plant))

    def test_mentioning_another_chapter_is_not_a_header(self):
        plant = PlantedContradiction("p", "knowledge_leak_before_learned", "direct", 5,
            "secret", ("knowledge_timing",), ("Ada", "scene:5"))
        issue = {"check_type": "knowledge_timing",
                 "message": "Ada uses knowledge before learning it in book 1 chapter 5"}
        self.assertFalse(issue_matches_contradiction(issue, plant))
        self.assertTrue(issue_matches_contradiction(
            issue | {"message": "book 1 chapter 5 scene 1: Ada uses knowledge learned in chapter 9"},
            plant))
        self.assertFalse(issue_matches_contradiction(
            issue | {"message": "chapter 9 contradicts Ada", "scene_id": "scene:5"}, plant))

    def test_different_suggestions_do_not_create_two_findings(self):
        plants = [PlantedContradiction(str(i), "character_attribute", "direct", 2,
                  "Conflict", ("drift",), ("amber", "scene:two")) for i in range(2)]
        issues = [{"check_type": "drift", "message": "chapter 2 contradicts amber",
                   "entity_ids": ["scene:two"], "suggested_action": advice}
                  for advice in ["check", "review"]]
        self.assertEqual(score_manuscript("m", 20, [], issues, plants)["detected_total"], 1)


def _plant(index=1, **changes):
    values = {
        "contradiction_id": str(index),
        "contradiction_type": "character_attribute",
        "variant": "direct",
        "chapter_number": 2,
        "description": "Conflicting amber attribute",
        "expected_check_types": ("canonical_fact_prose_drift",),
        "match_tokens": ("amber",),
        "scene_id": "scene:two",
    }
    return PlantedContradiction(**(values | changes))


def _issue(**changes):
    return {
        "severity": "warning",
        "check_type": "canonical_fact_prose_drift",
        "message": "chapter 2 contradicts amber",
        "entity_ids": [],
    } | changes


def _mara_handedness():
    return {
        "type": "character_attribute",
        "keyword": "right hand",
        "text": "Mara wrote with her right hand, though the ink blotted at every turn.",
        "evidence": ["handedness"],
        "chapter_number": 2,
        "scene_id": "scene:two",
        "subject_id": "character:mara",
        "attribute_fact_ids": ["canonical_fact:mara-handedness"],
        "attribute_actor_tokens": ("Mara Voss", "Mara", "Voss", "Moss"),
        "attribute_canonical_values": {"handedness": "left"},
    }


class AdversarialLocalization(unittest.TestCase):
    def test_chapter_cited_as_prior_account_is_not_finding_location(self):
        self.assertTrue(issue_matches_contradiction(_issue(), _plant()))
        cited = _issue(message="Ada's present account contradicts the amber account in chapter 2")
        self.assertFalse(issue_matches_contradiction(cited, _plant()))

    def test_exact_same_source_span_does_not_create_two_credits(self):
        span = {
            "scene_id": "scene:two",
            "scene_sha256": "0" * 64,
            "start_byte": 12,
            "end_byte": 17,
            "exact_quote": "amber",
        }
        first = _issue(evidence=span, entity_ids=["scene:two", "character:ada"])
        duplicate = first | {
            "message": "chapter 2: the amber description contradicts canon",
            "entity_ids": ["character:ada", "scene:two"],
        }
        later = duplicate | {"evidence": span | {"start_byte": 25, "end_byte": 30}}
        def detected(rows):
            return score_manuscript("m", 20, [], rows, [_plant(), _plant(2)])["detected_total"]
        self.assertEqual(detected([first, later]), 2)
        self.assertEqual(detected([first, duplicate]), 1)

    def test_recognizes_explicit_negative_contraction(self):
        negative = _issue(message="chapter 2 doesn't contradict amber")
        self.assertTrue(has_location(negative))
        self.assertFalse(issue_matches_contradiction(negative, _plant()))

    def test_recognizes_explicit_incompatibility(self):
        contradiction = _issue(message="chapter 2 is not consistent with amber")
        self.assertTrue(issue_matches_contradiction(contradiction, _plant()))
        contracted = contradiction | {"message": "chapter 2 isn’t consistent with amber"}
        self.assertTrue(issue_matches_contradiction(contracted, _plant()))

    def test_holdout_two_accepts_subject_and_structured_position(self):
        heldout_plant = {"type": "character_attribute", "keyword": "amber", "evidence": ["amber"],
                         "chapter_number": 2, "scene_id": "scene:two"}
        evidence = _issue(position={"book_number": 1, "chapter_number": 2, "scene_order": 1},
                         message="Ada's amber description conflicts with canon")
        both = evidence | {"entity_ids": ["scene:two"]}
        self.assertEqual(_score([both], [heldout_plant])["localized_detected"], 1)
        self.assertEqual(_score([evidence], [heldout_plant])["localized_detected"], 1)

    def test_holdout_two_rejects_mismatched_subject_in_the_right_scene(self):
        heldout_plant = {"type": "secret_leak", "keyword": "amber",
                         "chapter_number": 2, "scene_id": "scene:two"}
        wrong_secret = _issue(check_type="secret_leak", message="Ada reveals that the vault contains silver",
                             entity_ids=["scene:two"])
        right_secret = wrong_secret | {"message": "Ada reveals that the vault contains amber"}
        self.assertEqual(_score([right_secret], [heldout_plant])["localized_detected"], 1)
        self.assertEqual(_score([wrong_secret], [heldout_plant])["localized_detected"], 0)

    def test_holdout_two_checks_the_exact_canon_subject_when_available(self):
        heldout_plant = {"type": "secret_leak", "keyword": "amber", "scene_id": "scene:two",
                         "subject_id": "canonical_fact:amber"}
        wrong = _issue(check_type="secret_leak", message="Silver was disclosed in the note about amber",
                       entity_ids=["scene:two", "canonical_fact:silver"])
        correct = wrong | {"message": "The concealed fact was disclosed",
                           "entity_ids": ["scene:two", "canonical_fact:amber"]}
        self.assertEqual(_score([correct], [heldout_plant])["localized_detected"], 1)
        self.assertEqual(_score([wrong], [heldout_plant])["localized_detected"], 0)

    def test_holdout_two_matches_the_attribute_fact_and_its_character(self):
        plant = {"type": "character_attribute", "keyword": "right hand", "evidence": ["handedness"],
                 "chapter_number": 2, "scene_id": "scene:two", "subject_id": "character:mara",
                 "attribute_fact_ids": ("canonical_fact:mara-handedness",)}
        finding = _issue(
            message=("book 1 chapter 2 scene 1: 'handedness' conflicts with canonical value 'left' "
                     "(prose says 'right': Mara wrote with her right hand.) (bytes 10..40)"),
            position={"book_number": 1, "chapter_number": 2, "scene_order": 1},
        )
        for location_ids in ([], ["scene:two"]):
            for entities, expected in (
                (["canonical_fact:mara-handedness", "character:mara"], 1),
                (["canonical_fact:ilya-handedness", "character:ilya"], 0),
                (["canonical_fact:mara-height", "character:mara"], 0),
                (["canonical_fact:mara-handedness", "character:ilya"], 0),
            ):
                with self.subTest(entities=entities, location_ids=location_ids):
                    row = finding | {"entity_ids": entities + location_ids}
                    self.assertEqual(_score([row], [plant])["localized_detected"], expected)

    def test_holdout_two_unlinked_attribute_needs_its_planted_wording(self):
        plant = {"type": "character_attribute", "keyword": "right hand", "evidence": ["handedness"],
                 "chapter_number": 2, "scene_id": "scene:two"}
        for quote, expected in (("Mara wrote with her right hand.", 1),
                                ("Ilya raised his left hand.", 0)):
            with self.subTest(quote=quote):
                row = _issue(
                    message=("book 1 chapter 2 scene 1: 'handedness' conflicts with canonical value "
                             f"'left' (prose says 'right': {quote}) (bytes 10..40)"),
                )
                self.assertEqual(_score([row], [plant])["localized_detected"], expected)

    def test_holdout_two_reconstructs_the_attribute_subject_from_the_diagnostic(self):
        plant = {"type": "character_attribute", "keyword": "scar had never existed",
                 "evidence": ["scar"], "chapter_number": 10, "scene_id": "scene:ten",
                 "subject_id": "character:mara", "attribute_fact_ids": ["canonical_fact:mara-scar"],
                 "attribute_actor_tokens": ("Mara Voss", "Mara")}
        message = ("book 1 chapter 10 scene 1: 'scar' conflicts with canonical value 'left brow' "
                   "(prose says 'unscarred': The scar over Mara's brow had never existed, "
                   "and the mirror showed smooth skin.) (bytes 285..365)")
        for entity_ids in (["character:mara", "canonical_fact:mara-scar", "scene:ten"],
                           ["scene:ten"], []):
            with self.subTest(entity_ids=entity_ids):
                self.assertEqual(_score([_issue(message=message, entity_ids=entity_ids)],
                                        [plant])["localized_detected"], 1)
        for wrong in (message.replace("Mara's", "Ilya's"),
                      message.replace("The scar over Mara's brow had never existed",
                                      "Ilya's scar had never existed"),
                      message.replace("'scar' conflicts", "'height' conflicts")):
            with self.subTest(message=wrong):
                self.assertEqual(_score([_issue(message=wrong)], [plant])["localized_detected"], 0)
        diagnostic = message.split(" (prose says ", 1)[0]
        for actor, expected in (("Mara", 1), ("Ilya", 0)):
            with self.subTest(structured_quote=actor):
                row = _issue(message=diagnostic, evidence={
                    "scene_id": "scene:ten",
                    "exact_quote": f"The scar over {actor}'s brow had never existed.",
                })
                self.assertEqual(_score([row], [plant])["localized_detected"], expected)

    def test_holdout_two_rejects_the_pinned_bystander_warning_without_actor_ids(self):
        plant = _mara_handedness()
        # Both cd1a74d and e596c77 emitted this warning when the draft contained
        # Ilya's sentence at Mara's planted position. Only opaque IDs are normalized.
        finding = _issue(
            message=("book 1 chapter 2 scene 1: 'handedness' conflicts with canonical value 'right' "
                     "(prose says 'left': Ilya raised his left hand to stop Mara, though he "
                     "had lost the fingers on that side years ago.) (bytes 216..311)"),
        )
        for ids in (["canonical_fact:ilya-handedness", "character:ilya", "scene:two"],
                    ["scene:two"], []):
            with self.subTest(entity_ids=ids):
                self.assertEqual(
                    _score([finding | {"entity_ids": ids}], [plant])["localized_detected"], 0,
                )

    def test_holdout_two_localizes_pinned_attribute_warnings_with_modifiers(self):
        # Captured from both pinned detectors with only the draft's modifier added.
        cases = (
            (2, "mara", "handedness", "left", "right", "right hand", "216..293",
             "Mara always wrote with her right hand, though the ink blotted at every turn."),
            (4, "mara", "height", "six feet two", "69 in", "five feet nine", "157..249",
             "Mara easily stood five feet nine in her boots and had to duck under the sailmaker's awning."),
            (7, "ilya", "handedness", "right", "left", "left hand", "166..269",
             "Ilya suddenly raised his left hand to stop her, though he had lost the fingers on that side years ago."),
            (10, "mara", "scar", "left brow", "unscarred", "scar had never existed", "285..369",
             "The old scar over Mara's brow had never existed, and the mirror showed smooth skin."),
        )
        for chapter, actor, predicate, canonical, observed, keyword, offsets, quote in cases:
            scene = f"scene:{chapter}"
            subject = f"character:{actor}"
            fact = f"canonical_fact:{actor}-{predicate}"
            planted = next(p for p in SALT_CHAPTERS[chapter - 1]["plants"] if p["keyword"] == keyword)
            plant = planted | {
                "chapter_number": chapter, "scene_id": scene,
                "subject_id": subject, "attribute_fact_ids": [fact],
                "attribute_actor_tokens": (actor.title(),),
                "attribute_canonical_values": {predicate: canonical},
            }
            message = (f"book 1 chapter {chapter} scene 1: '{predicate}' conflicts with canonical "
                       f"value '{canonical}' (prose says '{observed}': {quote}) (bytes {offsets})")
            for ids in ([fact, subject, scene], [scene], []):
                with self.subTest(chapter=chapter, entity_ids=ids):
                    self.assertEqual(_score([_issue(message=message, entity_ids=ids)],
                                            [plant])["localized_detected"], 1)

    def test_holdout_two_modifier_gaps_keep_the_observed_claim_with_its_actor(self):
        plant = _mara_handedness()
        cases = (
            ("Ilya frowned. Mara quietly and deliberately wrote with her right hand.", 1),
            ("Mara, despite Ilya's warnings, wrote with her right hand.", 1),
            ("Mara (despite Ilya's warnings) wrote with her right hand.", 1),
            ("Mara wrote steadily with her bandaged right hand as Ilya watched.", 1),
            ("Mara's right hand firmly held the pen.", 1),
            ("Mara quietly watched as Ilya suddenly wrote with his right hand.", 0),
            ("Mara heard the sailor suddenly wrote with her right hand.", 0),
            ("Mara carefully held Ilya's right hand.", 0),
            ("Mara raised his right hand while Ilya carefully steadied the cup.", 0),
            ("Mara wrote with her right hand-shaped stamp while Ilya wrote with his right hand.", 0),
            ("Mara never wrote with her right hand, but Ilya always did.", 0),
            ("Mara wrote with her right hand?", 0),
            ("If Mara wrote with her right hand, she would smudge the ink.", 0),
            ("Ilya knew whether Mara wrote with her right hand.", 0),
        )
        diagnostic = "book 1 chapter 2 scene 1: 'handedness' conflicts with canonical value 'left'"
        for quote, expected in cases:
            for ids in (["scene:two"], []):
                with self.subTest(quote=quote, entity_ids=ids):
                    finding = _issue(
                        message=f"{diagnostic} (prose says 'right': {quote}) (bytes 216..311)",
                        entity_ids=ids,
                    )
                    self.assertEqual(_score([finding], [plant])["localized_detected"], expected)

    def test_holdout_two_requires_an_asserted_attribute_in_its_own_clause(self):
        cases = (
            ("Mara, if she wrote at all, wrote with her right hand.", 0),
            ("Mara (if she wrote at all) wrote with her right hand.", 0),
            ("Mara, unless she had stopped, wrote with her right hand.", 0),
            ("Mara (unless she had stopped) wrote with her right hand.", 0),
            ("Mara, despite the slant of the deck, wrote with her right hand.", 1),
            ("Mara (despite the slant of the deck) wrote with her right hand.", 1),
            ("Mara (unusually, but with great care) wrote with her right hand.", 1),
            ("Mara, unsure whether Ilya was finished, wrote with her right hand.", 1),
            ("Mara (unsure whether Ilya was finished) wrote with her right hand.", 1),
            ("By Ilya (if that was his name), Mara wrote with her right hand.", 1),
            ("By Ilya (if that was his name (not his brother's)), Mara wrote with her right hand.", 1),
            ("Ilya wondered (whether the ink had dried (after the spill), and Mara wrote with her right hand).", 0),
            ("Ilya asked whether Mara wrote with her right hand.", 0),
            ("The question was whether Ilya had finished, but Mara wrote with her right hand.", 1),
            ("The question was whether Ilya had finished, but then Mara wrote with her right hand.", 1),
            ("The question was whether Ilya had finished, but at the window Mara wrote with her right hand.", 1),
            ("The question was whether Ilya had finished, but beside the desk, Mara wrote with her right hand.", 1),
            ("In the kitchen beside Ilya, no one said Mara wrote with her right hand.", 0),
            ("The question was whether Ilya had finished, but in a dream Mara wrote with her right hand.", 0),
            ("The question was whether Ilya had finished, but in the play Mara wrote with her right hand.", 0),
            ("The question was whether Ilya had finished, but in the play, at the window, Mara wrote with her right hand.", 0),
            ("In a vision beside the stairwell, Mara wrote with her right hand.", 0),
            ("Ilya asked whether the alarm worked, but inside a simulation Mara wrote with her right hand.", 0),
            ("In an imagined rehearsal, Mara wrote with her right hand.", 0),
            ("In a projection, (if the light held, the lens would glow), Mara wrote with her right hand.", 0),
            ("The question was whether Ilya had finished, but (unusually) Mara wrote with her right hand.", 1),
            ("Ilya wondered whether the pen worked, but no one said Mara wrote with her right hand.", 0),
            ("Ilya wondered whether the pen worked, but at the window no one said Mara wrote with her right hand.", 0),
            ("Ilya wondered whether the pen worked, but (so no one said) Mara wrote with her right hand.", 0),
            ("Ilya considered whether to leave, and Mara wrote with her right hand.", 1),
            ("Ilya asked whether the sun had set and Mara wrote with her right hand.", 0),
            ("Ilya asked whether Mara wrote with her right hand, but she did not.", 0),
            ("Ilya asked whether Mara wrote with her right hand, but Mara wrote with her left hand.", 0),
            ("Ilya asked whether Mara wrote with her right hand, but Mara wrote with her right hand.", 1),
            ("If Ilya had finished, Mara wrote with her right hand.", 0),
            ("(If Ilya had finished), Mara wrote with her right hand.", 0),
            ("(If Ilya had finished, why was the door still open?) Mara wrote with her right hand.", 1),
            ("At dusk, (if Ilya had finished, the shutters would be closed), Mara wrote with her right hand.", 1),
            ("(If Ilya, the watchman on duty, had finished), Mara wrote with her right hand.", 0),
            ("(If the kit, the tin can included, was ready), Mara wrote with her right hand.", 0),
            ("(If the witnesses, Aunt May included, were ready), Mara wrote with her right hand.", 0),
            ("(If the scouts, their will intact, were ready), Mara wrote with her right hand.", 0),
            ("(If the scouts, their resolve intact, were ready), Mara wrote with her right hand.", 0),
            ("(If the witnesses were ready, Aunt May included), Mara wrote with her right hand.", 0),
            ("(If the scouts were ready, their will intact), Mara wrote with her right hand.", 0),
            ("(If the guards, who would be late, had arrived), Mara wrote with her right hand.", 0),
            ("(If the runners had arrived, the doors were open), Mara wrote with her right hand.", 1),
            ("Ilya asked whether it was late, but (if it was, would the light be on?) Mara wrote with her right hand.", 1),
            ("(If Ilya had finished), she sat down, and Mara wrote with her right hand.", 0),
            ("As for Mara, if Ilya had finished, she sat down, and Mara wrote with her right hand.", 0),
            ("At the desk, (unless the latch held), Mara sat down, and Mara wrote with her right hand.", 0),
            ("If Ilya was away, Mara sat by the window, and Mara wrote with her right hand.", 0),
            ("“If Ilya was away, Mara sat by the window, and Mara wrote with her right hand.”", 0),
            ("If Ilya left, he took the guide, but regardless of his choice, Mara wrote with her right hand.", 1),
            ("If Ilya left, he took the guide, but after a pause Mara wrote with her right hand.", 0),
            ("If Ilya had finished, Mara wrote with her left hand. Mara wrote with her right hand.", 1),
            ("Mara wrote with her right hand if Ilya was away.", 0),
            ("Mara wrote with her right hand (unless Ilya was home).", 0),
            ("Mara wrote with her right hand, but only if Ilya was away.", 0),
            ("Mara wrote with her right hand, but even then only if Ilya had left.", 0),
            ("Mara wrote with her right hand, but that was only if Ilya had left.", 0),
            ("Mara wrote with her right hand, but Ilya wondered whether it hurt.", 1),
            ("Mara wrote with her right hand while Ilya wondered whether the ink was dry.", 1),
        )
        self._assert_attribute_quote_scores(cases)

    def test_holdout_two_does_not_infer_narrative_scope_from_an_attached_location(self):
        cases = (
            ("In the story beneath the illustration, Mara wrote with her right hand.", 0),
            ("In the story by Ilya, Mara wrote with her right hand.", 0),
            ("In the story beside Ilya, Mara wrote with her right hand.", 0),
            ("On the screen beside Ilya, Mara wrote with her right hand.", 0),
            ("Beside Ilya, Mara wrote with her right hand.", 1),
            ("Near the stairs, Mara wrote with her right hand.", 1),
            ("The question was whether Ilya had finished, but near the stairs Mara wrote with her right hand.", 1),
            ("Near the stairs, in the story beneath the illustration, Mara wrote with her right hand.", 0),
            ("In the story beneath the illustration, Ilya had not finished, but regardless of his progress, Mara wrote with her right hand.", 0),
            ("In the story beneath the illustration, if Ilya had finished, he left, but regardless of his progress, Mara wrote with her right hand.", 0),
        )
        self._assert_attribute_quote_scores(cases)

    def test_holdout_two_credits_a_direct_assertion_after_an_explicit_frame_exit(self):
        self._assert_attribute_quote_scores((
            ("In the story beneath the illustration, Ilya dropped the pen, but outside the story Mara wrote with her right hand.", 1),
            ("In the story beneath the illustration, Ilya dropped the pen, but beside Ilya Mara wrote with her right hand.", 0),
            ("In the story beneath the illustration, Ilya dropped the pen, but outside the window Mara wrote with her right hand.", 0),
            ("In the story beneath the illustration, Ilya dropped the pen. Outside the story Mara wrote with her right hand.", 1),
            ("Within the rehearsal, Ilya kept the pen, and outside the rehearsal, beside the stairs, Mara wrote with her right hand.", 1),
            ("In the unfinished story, Ilya left, yet outside the unfinished story Mara wrote with her right hand.", 1),
            ("In an unfinished story, Ilya left, yet outside that story Mara wrote with her right hand.", 1),
            ("In an unfinished story, Ilya left, yet outside a different story Mara wrote with her right hand.", 0),
            ("In the   , Ilya left, but outside the story Mara wrote with her right hand.", 0),
            ("In the story, if Ilya had finished, he left, but outside the story Mara wrote with her right hand.", 1),
            ("If Ilya had finished, in the story he left, but outside the story Mara wrote with her right hand.", 0),
            ("In the story beneath the illustration, Ilya left, but outside the story no one said Mara wrote with her right hand.", 0),
            ("Ilya nodded, but in the story he dropped the pen, yet outside the story Mara wrote with her right hand.", 1),
            ("In the story Ilya dropped the pen, but outside the story Mara wrote with her right hand.", 1),
            ("In the story, Ilya dropped the pen, but outside the story, if Ilya was away, Mara wrote with her right hand.", 0),
            ("In the story, Ilya dropped the pen, but outside the story, in the play Mara wrote with her right hand.", 0),
        ))

    def test_holdout_two_inner_exit_does_not_leave_the_enclosing_frame(self):
        self._assert_attribute_quote_scores((
            ("In the cabin in the story, Ilya dropped the pen, but outside the cabin Mara wrote with her right hand.", 0),
            ("In the cabin in Ilya’s dream, Ilya dropped the pen, but outside the cabin Mara wrote with her right hand.", 0),
            ("In the story, inside the cabin, Ilya dropped the pen, but outside the cabin Mara wrote with her right hand.", 0),
            ("In the cabin in the story, Ilya dropped the pen, but outside the story Mara wrote with her right hand.", 1),
            ("In the cabin in the story, Ilya dropped the pen, but outside the story, inside the cabin, Mara wrote with her right hand.", 0),
            ("Within the garden inside the model beneath the loft, Ilya left, but outside the garden Mara wrote with her right hand.", 0),
            ("In the cabin inside the larger cabin, Ilya left, but outside the cabin Mara wrote with her right hand.", 0),
            ("In the cabin inside the larger cabin, Ilya left, but outside the larger cabin Mara wrote with her right hand.", 1),
            ("In the small cabin inside the cabin, Ilya left, but outside the cabin Mara wrote with her right hand.", 0),
            ("In the north cabin inside the north cabin, Ilya left, but outside the north cabin Mara wrote with her right hand.", 0),
            ("In the story beside the cabin in the woods, Ilya left, but outside the woods Mara wrote with her right hand.", 0),
            ("In the story beneath the illustration, Ilya dropped the pen, but outside the story Mara wrote with her right hand.", 1),
        ))

    def test_holdout_two_tracks_an_enclosure_introduced_by_of(self):
        self._assert_attribute_quote_scores((
            ("In the cabin in the second act of the play, Ilya dropped the pen, but outside the second act Mara wrote with her right hand.", 0),
            ("In the cabin in the second act of the play, Ilya dropped the pen, but outside the second act of the play Mara wrote with her right hand.", 0),
            ("In the cabin in the second act of the play, Ilya dropped the pen, but outside the play Mara wrote with her right hand.", 1),
            ("Within the first movement of the unfinished score, Ilya dropped the pen, yet outside the score Mara wrote with her right hand.", 1),
            ("Within the first movement of the unfinished score, Ilya dropped the pen, yet outside the first movement Mara wrote with her right hand.", 0),
            ("In the story near the cabin of the inn, Ilya left, but outside the inn Mara wrote with her right hand.", 0),
        ), with_typed_controls=True)

    def test_holdout_two_distinguishes_frame_ownership_from_an_enclosure(self):
        self._assert_attribute_quote_scores((
            ("In the dream of the pilot, Ilya dropped the pen, but outside the dream Mara wrote with her right hand.", 1),
            ("In the dream of the giant, Ilya dropped the pen, but outside the giant Mara wrote with her right hand.", 0),
            ("In the pilot's dream, Ilya dropped the pen, but outside the dream Mara wrote with her right hand.", 1),
            ("In the dream, Ilya dropped the pen, but outside the dream Mara wrote with her right hand.", 1),
            ("In the opening of the story, Ilya dropped the pen, but outside the story Mara wrote with her right hand.", 1),
            ("In the opening of the story, Ilya dropped the pen, but outside the opening Mara wrote with her right hand.", 0),
            ("In the cabin within the dream of the pilot, Ilya dropped the pen, but outside the cabin Mara wrote with her right hand.", 0),
            ("In the cabin within the dream of the pilot, Ilya dropped the pen, but outside the dream Mara wrote with her right hand.", 1),
            ("In the tale of a new crew, Ilya dropped the pen, but outside the crew Mara wrote with her right hand.", 0),
            ("In the tale of a new crew, Ilya dropped the pen, but outside the tale Mara wrote with her right hand.", 1),
        ), with_typed_controls=True)

    def test_holdout_two_tracks_divisions_and_containing_settings(self):
        plant = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"In the {setting}, Ilya dropped the pen, but outside the {exit_reference} {plant}", score)
            for setting, inner, outer in (
                ("final scene of the play", "final scene", "play"),
                ("cabin of the ship", "cabin", "ship"),
                ("final scene in the play", "final scene", "play"),
                ("upper deck of the ferry", "upper deck", "ferry"),
            )
            for exit_reference, score in ((inner, 0), (outer, 1))
        ) + (
            (f"In the nightmare of the helmsman, Ilya dropped the pen, but outside the nightmare {plant}", 1),
            (f"In the nightmare of the helmsman, Ilya dropped the pen, but outside the helmsman {plant}", 0),
        ), with_typed_controls=True)

    def test_holdout_two_frame_exits_follow_the_setting_and_not_its_owner(self):
        assertion = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"In the {setting}, Ilya dropped the pen, but outside the {reference} {assertion}", score)
            for setting, exits in (
                ("workshop of the cobbler", (("workshop", 1), ("cobbler", 0))),
                ("wagon of the traveling merchant", (("wagon", 1), ("traveling merchant", 0))),
                ("hallucination of the escaped sailor", (("hallucination", 1), ("escaped sailor", 0))),
                ("first episode of the serial", (("episode", 0), ("serial", 1))),
            )
            for reference, score in exits
        ) + (
            (f"In the cobbler's workshop, Ilya left, but outside the workshop {assertion}", 1),
            (f"In the cobbler's workshop, Ilya left, but outside the cobbler {assertion}", 0),
            (f"In the workshop inside the mill, Ilya left, but outside the workshop {assertion}", 0),
            (f"In the workshop inside the mill, Ilya left, but outside the mill {assertion}", 1),
        ), with_typed_controls=True)

    def test_holdout_two_resolves_containment_and_leaves_ambiguous_genitives_open(self):
        assertion = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"In the {setting}, Ilya dropped the pen, but outside the {reference} {assertion}", score)
            for setting, exits in (
                ("kitchen of the manor", (("kitchen", 0), ("manor", 1))),
                ("engine room of the ferry", (("engine room", 0), ("ferry", 1))),
                ("pantry of the farmhouse", (("pantry", 0), ("farmhouse", 1))),
                ("observation deck of the submarine", (("deck", 0), ("submarine", 1))),
                ("conservatory of the violinist", (("conservatory", 1), ("violinist", 0))),
                ("alcove of the association", (("alcove", 0), ("association", 0))),
                ("alcove of the checklist", (("alcove", 0), ("checklist", 0))),
                ("room of the east wing of the palace", (("wing", 0), ("palace", 1))),
                ("dream of the town", (("dream", 1), ("town", 0))),
                ("pantry of the farmhouse inside the model", (("farmhouse", 0), ("model", 1))),
                ("conservatory of the violinist inside the model", (("conservatory", 0), ("model", 0))),
            )
            for reference, score in exits
        ), with_typed_controls=True)

    def test_holdout_two_exits_from_experiences_and_owned_locations(self):
        plant = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"In the {setting}, Ilya dropped the pen, but outside {exit_name} {plant}", score)
            for setting, exits in (
                ("nightmare of Ada", (("the nightmare", 1), ("Ada", 0))),
                ("nightmare of Ada inside a play", (("the nightmare", 0), ("the play", 0))),
                ("cabin inside the nightmare of Ada", (("the cabin", 0), ("the nightmare", 1))),
                ("vision of Elio Marín", (("the vision", 1), ("the town", 0))),
                ("memory of winter", (("the memory", 1), ("the winter", 0))),
                ("office of the mayor", (("the office", 1), ("the mayor", 0))),
                ("cabin of the ranger", (("the cabin", 1), ("the ranger", 0))),
                ("study of the acting governor", (("the study", 1), ("the governor", 0))),
                ("cabin of the park warden", (("the cabin", 1), ("the warden", 0))),
                ("office of the embassy", (("the office", 0),)),
                ("cabin of the liner", (("the cabin", 0), ("the liner", 1))),
                ("office of the tower", (("the office", 0),)),
                ("deck of Eclipse", (("the deck", 0),)),
                ("cabin of the stranger inside a story", (("the cabin", 0),)),
            )
            for exit_name, score in exits
        ), with_typed_controls=True)

    def test_holdout_two_preserves_a_named_vessel_enclosing_an_inner_space(self):
        assertion = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"{setting}, Ilya dropped the pen, but outside the {exit_name} {assertion}", score)
            for setting, exits in (
                ("In the cabin of the trawler Ranger", (
                    ("cabin", 0), ("trawler Ranger", 1), ("trawler Ranger II", 0),
                )),
                ("On the deck of the ferry President", (
                    ("deck", 0), ("ferry President", 1), ("ferry Chancellor", 0),
                )),
                ("In the cabin of the old ferry North Star", (
                    ("cabin", 0), ("old ferry North Star", 1), ("old ferry North", 0),
                )),
                ("In the launch ceremony of the yacht President", (("launch ceremony", 0), ("yacht President", 0))),
                ("In the cabin of the forest ranger", (("cabin", 1), ("forest ranger", 0))),
                ("On the deck of the acting president", (("deck", 1), ("acting president", 0))),
                ("In the cabin of the ferry pilot", (("cabin", 1), ("ferry pilot", 0))),
            )
            for exit_name, score in exits
        ), with_typed_controls=True)

    def test_holdout_two_preserves_a_work_enclosing_a_represented_experience(self):
        assertion = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"In the {setting}, Ilya dropped the pen, but outside the {exit_name} {assertion}", score)
            for setting, exits in (
                ("nightmare of Lin Chen", (("nightmare", 1), ("play", 0))),
                ("nightmare of Lin Chen staged as part of the play", (("nightmare", 0), ("play", 0))),
                ("nightmare of the sailor reworked as a scene of the film", (("nightmare", 0), ("film", 0))),
                ("nightmare of Lin Chen enacted in the play", (("nightmare", 0), ("play", 0))),
                ("nightmare depicted in the play", (("nightmare", 0), ("play", 1))),
                ("vision of Jo Kim", (("vision", 1),)),
                ("vision of Jo Kim restaged for the screen", (("vision", 0),)),
                ("vision of Jo Kim restaged for Hamlet", (("vision", 0),)),
                ("memory of last winter", (("memory", 1),)),
            )
            for exit_name, score in exits
        ), with_typed_controls=True)

    def test_holdout_two_localizes_exits_from_experiences_with_subject_matter(self):
        assertion = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"In the {setting}, Ilya dropped the pen, but outside the {exit_name} {assertion}", score)
            for setting, exits in (
                ("memory of her childhood", (("memory", 1), ("childhood", 0))),
                ("nightmare of Ilya’s escape", (("nightmare", 1), ("escape", 0))),
                ("dream of childhood and home", (("dream", 1), ("home", 0))),
                ("memory of the end of winter", (("memory", 1), ("winter", 0))),
                ("memory of letters from home", (("memory", 1), ("home", 0))),
                ("nightmare of the sailor from Bristol", (("nightmare", 1), ("sailor", 0))),
                ("dream of peace for all children", (("dream", 1), ("children", 0))),
                ("memory of the closing of the play", (("memory", 1), ("play", 0))),
                ("dream of a new ending for the film", (("dream", 1), ("film", 0))),
                ("dream of reading from Hamlet", (("dream", 1), ("Hamlet", 0))),
                ("memory of her childhood staged as part of the play", (("memory", 0), ("play", 0))),
                ("memory of letters from home restaged for the film", (("memory", 0), ("film", 0))),
                ("dream of a new ending adapted from Hamlet", (("dream", 0), ("Hamlet", 0))),
                ("nightmare of the sailor written as a play", (("nightmare", 0), ("play", 0))),
                ("nightmare of the sailor's years as a film editor", (("nightmare", 1), ("editor", 0))),
            )
            for exit_name, score in exits
        ), with_typed_controls=True)

    def test_holdout_two_preserves_numbered_and_possessive_work_enclosures(self):
        assertion = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"In the {setting}, Ilya dropped the pen, but outside the {exit_name} {assertion}", score)
            for setting, exit_name, score in (
                ("nightmare of the sailor shown as scene two of the play", "nightmare", 0),
                ("nightmare of the sailor shown as the play’s opening scene", "nightmare", 0),
                ("nightmare of the sailor shown as the opening scene of Hamlet", "nightmare", 0),
                ("nightmare of the sailor spliced into the film", "nightmare", 0),
                ("nightmare of the sailor depicted as an episode from the serial", "nightmare", 0),
                ("nightmare of the sailor portrayed as part of act three of the play", "nightmare", 0),
                ("nightmare of the sailor depicted as a play for television", "nightmare", 0),
                ("memory of letters from home reenacted for the film", "memory", 0),
                ("nightmare of the sailor shown as the opening scene of the play", "nightmare", 0),
                ("nightmare of the sailor staged as scene two of the play", "nightmare", 0),
                ("nightmare of the sailor depicted as a play", "nightmare", 0),
                ("memory of letters from home restaged for the film", "memory", 0),
                ("nightmare of the sailor reading scene two of the play", "nightmare", 1),
                ("dream of her first years as part of the chorus of the play", "dream", 1),
                ("nightmare of the sailor hired as the play’s lighting director", "nightmare", 1),
                ("memory of letters slipped into her coat", "memory", 1),
                ("memory of tickets purchased for the play", "memory", 1),
                ("memory of a quotation copied from the book", "memory", 1),
                ("dream of songs performed as a child", "dream", 1),
                ("dream of songs performed for her family", "dream", 1),
                ("dream of the letters shown as act IV of the play The Lantern", "dream", 0),
                ("nightmare of the sailor as scene two of the play", "nightmare", 0),
                ("dream of the sailor’s years as the play’s stage director", "dream", 1),
            )
        ), with_typed_controls=True)

    def test_holdout_two_preserves_explicit_staging_in_a_work(self):
        self._assert_attribute_quote_scores(tuple(
            (f"In the {setting}, Ilya dropped the pen, but outside the {exit_name} "
             "Mara wrote with her right hand.", score)
            for setting, exit_name, score in (
                ("memory of the fire restaged for the documentary", "memory", 0),
                ("dream of the flood staged as a ballet", "dream", 0),
                ("nightmare of the plague adapted for the podcast", "nightmare", 0),
                ("memory of the fire restaged for the documentary about local history", "memory", 0),
                ("memory of the fire restaged for the film The Road to Noon", "memory", 0),
                ("memory of her brother watching the documentary", "memory", 1),
                ("dream of her brother watching the ballet", "dream", 1),
                ("memory of the dancer interviewed for the documentary", "memory", 1),
                ("memory of the fire never restaged for the film", "memory", 1),
                ("memory of the dancer who performed for the film", "memory", 1),
                ("memory of the aria she performed for the film", "memory", 1),
                ("memory of the sailor who had been chosen as the film’s lead", "memory", 1),
                ("memory of her brother saying he performed for the film", "memory", 1),
                ("memory of the fire retold as a radio drama", "memory", 0),
                ("memory of the fire retold for the podcast", "memory", 0),
                ("memory of the fire told as a radio drama", "memory", 0),
                ("dream of the flood recast as a ballet", "dream", 0),
                ("memory of the fire adapted directly for the documentary", "memory", 0),
                ("memory of the fire not yet adapted for the documentary", "memory", 1),
                ("memory of the fire restaged for the film The Wanderer’s Return", "memory", 0),
                ("memory of the fire restaged for the film “Under the Ashes”", "memory", 0),
                ("memory of the fire that was restaged for the documentary", "memory", 0),
                ("memory of the song performed for Mara", "memory", 1),
                ("memory of the shipyard known as the film location", "memory", 1),
                ("dream of her first summer singing as part of Ada’s chorus", "dream", 1),
                ("memory of the attendant advertised as part of the exhibition", "memory", 1),
            )
        ), with_typed_controls=True)

    def test_holdout_two_distinguishes_insertion_in_a_work_from_physical_actions(self):
        self._assert_attribute_quote_scores(tuple(
            (f"In the {setting}, Ilya dropped the pen, but outside the {exit_name} "
             "Mara wrote with her right hand.", score)
            for setting, exit_name, score in (
                ("memory of the ticket she slipped into the book", "memory", 1),
                ("memory of her ticket slipped into the book", "memory", 1),
                ("memory of a dry leaf pressed into the book", "memory", 1),
                ("nightmare of the sailor who stared into the book", "nightmare", 1),
                ("memory of a clipping pasted into the book", "memory", 1),
                ("memory of her sister who was writing a name into the book", "memory", 1),
                ("memory of a line quoted from the book", "memory", 1),
                ("memory of the fire edited into the film", "memory", 0),
                ("memory of the testimony incorporated into the memoir", "memory", 0),
                ("memory of the complaint written into the novel", "memory", 0),
                ("memory of a tutor who wrote into the newspaper", "memory", 1),
                ("memory of the story she edited into the film", "memory", 1),
            )
        ), with_typed_controls=True)

    def test_holdout_two_bounds_the_frame_before_a_main_clause_with_a_supplement(self):
        assertion = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"In the {setting}{delimiter} {clause}, but outside the {exit_name} {assertion}", score)
            for setting, clause, exit_name, score in (
                ("cabin of the trawler Cormorant", "Ilya called the ranger, startling his crew", "cabin", 0),
                ("cabin of the trawler Cormorant", "Ilya called the ranger, startling his crew", "trawler Cormorant", 1),
                ("cabin of the trawler Cormorant", "Ilya saw the ranger, inadvertently startling his crew", "cabin", 0),
                ("cabin of the trawler Cormorant", "Ilya saw the ranger, inadvertently startling his crew", "trawler Cormorant", 1),
                ("ranger’s cabin", "a lantern flickered, startling Ilya", "cabin", 1),
                ("ranger’s cabin", "a lantern flickered, startling Ilya", "lantern", 0),
                ("hall inside the dream", "a lantern flickered, startling Ilya", "dream", 1),
                ("cabin of the ranger", "the young courier waited, although nobody came", "cabin", 1),
            )
            for delimiter in ("", ",")
        ), with_typed_controls=True)

    def test_holdout_two_resolves_work_roles_at_the_attached_action(self):
        assertion = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"In the {setting}, Ilya dropped the pen, but outside the {exit_name} {assertion}", score)
            for setting, exit_name, score in (
                ("memory of the fire recreated as a play", "memory", 0),
                ("memory of the fire turned into a play", "memory", 0),
                ("dream of the deluge fictionalized as a film", "dream", 0),
                ("memory of the fire reconstructed as the opening scene of the play", "memory", 0),
                ("memory of the artist who recreated the playbill", "memory", 1),
                ("memory of the saboteur arrested as part of act two of the play", "memory", 1),
                ("memory of the dancer who performed for the documentary", "memory", 1),
                ("memory of the fire (which burned all night, damaging the mill) restaged for the documentary", "memory", 0),
                ("nightmare of the sailor (whose ship sank) staged as the opening scene of the play", "nightmare", 0),
                ("nightmare of the sailor who (during rehearsals) staged the opening scene of the play", "nightmare", 1),
                ("memory of the warehouse fire inserted into the film", "memory", 0),
                ("memory of the receipt inserted into the book", "memory", 1),
                ("memory of the linen strip integrated into the book by its binder as a page marker", "memory", 1),
                ("memory of a ribbon integrated into the book as a bookmark", "memory", 1),
                ("memory of a ribbon integrated into the illustrated novel by its binder as a bookmark", "memory", 1),
                ("memory of the scene integrated into the film by its editor as a flashback", "memory", 0),
                ("memory of the scene integrated into the book A Life as a Bookmark", "memory", 0),
                ("memory of the scene integrated into the book by its editor not as a page marker", "memory", 0),
                ("memory of the line incorporated into the book with a ribbon the author used as a bookmark", "memory", 0),
            )
        ), with_typed_controls=True)

    def test_holdout_two_retains_enclosures_stated_in_parentheses(self):
        assertion = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"{lead}in the {setting}, Ilya dropped the pen, but outside the {exit_name} {assertion}", score)
            for setting, exit_name, score in (
                ("cabin (inside the trawler Cormorant)", "cabin", 0),
                ("cabin (inside the trawler Cormorant)", "trawler Cormorant", 1),
                ("cabin (inside the trawler Cormorant, beside the wheelhouse)", "trawler Cormorant", 1),
                ("cabin inside the trawler Cormorant", "cabin", 0),
                ("ranger’s cabin (beside the trawler Cormorant)", "cabin", 1),
                ("hall (inside the dream)", "hall", 0),
                ("hall (inside the dream)", "dream", 1),
                ("memory of the flood (which was staged for the documentary about the flood)", "memory", 0),
                ("memory of the flood which was staged for the documentary about the flood", "memory", 0),
                ("memory of the flood (possibly staged for the documentary about the flood)", "memory", 1),
                ("memory of the flood (which was never staged for the documentary)", "memory", 1),
                ("memory of the flood (which damaged the mill) restaged for the documentary", "memory", 0),
            )
            for lead in ("", "The bell sounded, and ")
        ) + (
            ("In the cabin (inside the trawler Cormorant; its engine had stopped), Ilya waited, "
             f"but outside the cabin {assertion}", 0),
            ("In the cabin (inside the trawler Cormorant; its engine had stopped), Ilya waited, "
             f"but outside the trawler Cormorant {assertion}", 1),
            (f"In the cabin (inside the trawler Cormorant), {assertion[:-1]}, "
             "but outside the cabin Ilya waited.", 0),
            ("In the cabin (inside the trawler Cormorant), Ilya waited, but outside the trawler Cormorant "
             "Mara wrote with her right hand only if it was daylight.", 0),
        ), with_typed_controls=True)

    def test_holdout_two_keeps_restrictive_content_before_the_independent_clause(self):
        assertion = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"In the memory of the flood {description}, {clause}, but outside the memory {assertion}", score)
            for description, score in (
                ("a film crew had staged as the opening scene of the documentary", 0),
                ("staged as the opening scene of the documentary", 0),
                ("a film crew remembered", 1),
            )
            for clause in ("shivering in the cold, Ilya gathered the kindling", "morning broke", "dawn broke",
                           "Ilya gathered the kindling")
        ) + (
            ("In the ranger’s cabin a lantern flickered, startling Ilya, "
             f"but outside the cabin {assertion}", 1),
            ("In the memory of the flood a film crew had staged as the opening scene of the documentary "
             f"Ilya gathered the kindling, shivering in the cold, but outside the memory {assertion}", 0),
            ("In the memory of the flood a film crew had staged the opening scene of the documentary, "
             f"startling Ilya, but outside the memory {assertion}", 1),
        ), with_typed_controls=True)

    def test_holdout_two_distinguishes_physical_print_roles_from_representation(self):
        assertion = "Mara wrote with her right hand."
        self._assert_attribute_quote_scores(tuple(
            (f"In the memory of the {setting}, Ilya dropped the pen, but outside the memory {assertion}", score)
            for setting, score in (
                ("pressed violet inserted into the paperback book for safekeeping", 1),
                ("pressed violet inserted into the paperback novel for safekeeping", 1),
                ("receipt inserted into the memoir by the librarian to mark her page", 1),
                ("receipt inserted into the paperback novel", 1),
                ("passage inserted into the paperback novel", 0),
                ("passage inserted into the paperback book", 0),
                ("argument inserted into the paperback novel by its author to explain the feud", 0),
                ("argument inserted into the opening chapter of the book by its author to explain the feud", 0),
                ("blank sheets turned into an empty book for Mara to fill", 1),
                ("blank pages turned into a blank comic for Ilya to fill", 1),
                ("blank sheets sewn into an empty book for Mara to fill", 1),
                ("fire turned into a play", 0),
                ("ghost incorporated into the novel by its author as an imaginary bookmark", 0),
                ("ghost incorporated into the novel by its author as an imaginary character", 0),
                ("silk ribbon incorporated into the novel by its binder as a physical bookmark", 1),
                ("watercolor incorporated into the novel by its illustrator as a printed page divider", 0),
                ("silk ribbon incorporated into the novel by its binder as a physical page divider", 1),
                ("ghost inserted into the novel as an imaginary bookmark", 0),
                ("watercolor inserted into the novel as a printed page divider", 0),
                ("silk ribbon inserted into the novel as a physical page divider", 1),
            )
        ), with_typed_controls=True)

    def test_holdout_two_resolves_claims_in_their_parenthetical_scope(self):
        assertion = "Mara wrote with her right hand"
        self._assert_attribute_quote_scores((
            (f"Ilya found her account (the first page was empty. In the dream, {assertion}).", 0),
            (f"Ilya found her account (the first page was empty; in the dream, {assertion}).", 0),
            (f"Ilya found her account. In the dream, {assertion}.", 0),
            (f"Ilya found her account (the first page was empty. {assertion}).", 1),
            (f"Ilya found her account (the first page was empty). {assertion}.", 1),
            (f"Ilya found her account (in the dream, {assertion}).", 0),
            (f"Ilya found her account ({assertion}).", 1),
            (f"In the dream, Ilya found her account ({assertion}).", 0),
            (f"Ilya waited (the account only asked whether {assertion}).", 0),
            (f"Ilya checked (whether the account was empty, and {assertion}).", 0),
            (f"Ilya checked (the account was empty, and {assertion}).", 1),
            (f"Ilya recorded (that the page was empty, and {assertion}).", 0),
            (f"Ilya found her account ({assertion}?).", 0),
            (f"Ilya found her account (watching as {assertion}).", 0),
            ("Ilya found her account (Mara writing with her right hand).", 0),
            ("Ilya found her account (Mara’s right hand waving).", 0),
            ("Ilya found her account (Mara writes with her right hand).", 1),
            ("Mara (quietly) wrote with her right hand.", 1),
            (f"Ilya found her account (it was empty; in the dream, {assertion}), but {assertion}.", 1),
        ), with_typed_controls=True)

    def test_holdout_two_preserves_qualified_physical_print_purposes(self):
        self._assert_attribute_quote_scores(tuple(
            (f"In the memory of the {setting}, Ilya dropped the pen, but outside the memory "
             "Mara wrote with her right hand.", score)
            for setting, score in (
                ("pressed violet inserted into the paperback book for safekeeping until Mara returned", 1),
                ("pressed violet inserted into the paperback book to mark the page where Mara stopped reading", 1),
                ("pressed violet inserted into the paperback book for safekeeping", 1),
                ("pressed violet inserted into the paperback book to mark her page", 1),
                ("passage inserted into the paperback book to explain the feud", 0),
                ("pressed violet inserted into the paperback novel for safekeeping until dawn", 1),
                ("ticket inserted into the memoir to mark her page before the librarian came back", 1),
                ("ticket inserted into the memoir to keep her place while she answered the bell", 1),
                ("line inserted into the paperback book with a receipt she used to mark her page", 0),
                ("pressed violet inserted into the paperback book not for safekeeping until Mara returned", 0),
                ("ghost inserted into the novel as an imaginary bookmark before the scene ended", 0),
                ("watercolor incorporated into the novel as a printed page divider where the scene ended", 0),
            )
        ), with_typed_controls=True)

    def test_holdout_two_accepts_temporal_leads_before_an_assertion_in_an_aside(self):
        assertion = "Mara wrote with her right hand"
        self._assert_attribute_quote_scores(tuple(
            (f"Ilya put the ledger down ({aside}).", score)
            for aside, score in (
                (f"as he watched, {assertion}", 1),
                (f"after he sat down, {assertion}", 1),
                (f"meanwhile, {assertion}", 1),
                (f"then, {assertion}", 1),
                (f"when the bell rang, {assertion}", 1),
                (f"then, once the shutters closed, {assertion}", 1),
                (f"as the rain fell, {assertion}", 1),
                (f"as a lantern flickered, {assertion}", 1),
                (f"as he walked down the corridor, {assertion}", 1),
                (f"as he sat down, {assertion}", 1),
                (f"while waiting for the ink to dry, {assertion}", 1),
                (f"watching as {assertion}", 0),
                (f"as {assertion}, Ilya watched", 0),
                (f"as he watched, Ilya wrote with his right hand", 0),
                (f"as he watched, Mara writing with her right hand", 0),
                (f"as the diary claimed, {assertion}", 0),
                (f"as the narrator describes, {assertion}", 0),
                (f"as a character in the novel, {assertion}", 0),
                (f"as a character portrayed in the novel, {assertion}", 0),
                (f"after he sat down, if the ink dried, {assertion}", 0),
                (f"then, in the dream, {assertion}", 0),
                (f"meanwhile, {assertion} only if the ink dried", 0),
            )
        ), with_typed_controls=True)

    def test_holdout_two_keeps_represented_content_in_scope_with_a_print_purpose(self):
        self._assert_attribute_quote_scores(tuple(
            (f"In the memory of the {setting}, Ilya dropped the pen, but outside the memory "
             "Mara wrote with her right hand.", score)
            for setting, score in (
                ("imaginary bookmark inserted into the novel to mark the page where its fictional narrator stopped reading", 0),
                ("fictional bookmark invented by its author and inserted into the novel to mark the page "
                 "where its narrator stopped reading", 0),
                ("fictional scene edited into the novel to mark the page where the chapter switches narrators", 0),
                ("passage written into the novel to mark the page where the chapter switches narrators", 0),
                ("fictitious ticket inserted into the memoir for safekeeping until Mara returned", 0),
                ("fictitious ticket inserted into the memoir", 0),
                ("pressed violet inserted into the novel to mark the page where Mara stopped reading", 1),
                ("silk ribbon inserted into the novel by its binder to mark the page where Mara stopped reading", 1),
                ("silk ribbon incorporated into the novel by its binder to mark the page where its fictional "
                 "narrator leaves home", 1),
                ("ticket inserted into the memoir for safekeeping until Mara returned", 1),
            )
        ), with_typed_controls=True)

    def test_holdout_two_distinguishes_attribution_from_concurrent_action(self):
        assertion = "Mara wrote with her right hand"
        self._assert_attribute_quote_scores(tuple(
            (f"Ilya put the ledger down ({lead}, {assertion}).", score)
            for lead, score in (
                ("as the fictional narrator reports in the opening chapter", 0),
                ("as the fictional narrator reports", 0),
                ("as the fictional narrator reports it in the opening chapter", 0),
                ("as the fictional narrator tells it", 0),
                ("as the novelist writes in her invented account", 0),
                ("as the author wrote in her novel", 0),
                ("as the chronicler reports from her invented archive", 0),
                ("as the narrator explains in the first chapter", 0),
                ("as the editor notes in her account", 0),
                ("as the narrator explains the rules to the players", 1),
                ("as the librarian filed reports in the cabinet", 1),
                ("as the experienced librarian reports in her account", 0),
                ("as she reported the robbery to the police", 1),
                ("as the author wrote a letter", 1),
                ("as the author wrote in red ink", 1),
                ("as he wrote at the desk", 1),
                ("as the librarian sorted the receipts", 1),
                ("as the bell rang", 1),
                ("while he held the door, in the dream", 0),
            )
        ) + (
            (f"As the narrator reports in the opening chapter, {assertion}.", 0),
            ("Ilya put the ledger down (as the narrator reports in the opening chapter, Ilya picked "
             f"up the pen, and {assertion}).", 0),
            ("Ilya put the ledger down (as the narrator reports in the opening chapter, Ilya picked "
             f"up the pen; {assertion}).", 1),
        ), with_typed_controls=True)

    def test_holdout_two_report_lead_requires_the_following_claim_as_its_content(self):
        self._assert_attribute_quote_scores(tuple(
            (f"Ilya put the ledger down ({lead}, Mara wrote with her right hand).", score)
            for lead, score in (
                ("as he reported to the fire station for duty", 1),
                ("as the courier reported to the station for work", 1),
                ("before he reported to the fire station for duty", 1),
                ("as he checked in at the fire station for duty", 1),
                ("as she reported from the fire station that the roadway had reopened", 1),
                ("as the firefighter reports that the road has reopened", 1),
                ("as the fictional narrator reports from the abandoned farmhouse in the story", 0),
                ("as the fictional narrator reports in the opening chapter", 0),
                ("as the witness reports to us for posterity", 0),
                ("as the sworn witness explains in her testimony", 0),
                ("as the public-address announcer tells it", 0),
            )
        ) + (
            ("Ilya put the ledger down (as he reported to the fire station for duty, in the dream, "
             "Mara wrote with her right hand).", 0),
        ), with_typed_controls=True)

    def test_holdout_two_resolves_the_action_governing_a_printed_or_spoken_object(self):
        self._assert_attribute_quote_scores(tuple(
            (f"Ilya put the ledger down ({lead}, Mara wrote with her right hand).", score)
            for lead, score in (
                ("as the nurse took notes in her notebook", 1),
                ("as she took notes in her notebook", 1),
                ("as the nurse took a note in her notebook", 1),
                ("as the dispatcher read reports from the field", 1),
                ("as the dispatcher read the reports from the field", 1),
                ("as the investigator put claims in separate folders", 1),
                ("as the nurse files notes in her notebook", 1),
                ("as the insurance claims clerk reports in her account", 0),
                ("as the dispatcher reports from the field", 0),
                ("as the novelist narrates in her novel", 0),
                ("as the novelist writes in her novel", 0),
                ("as the novelist narrates the introduction to the audiobook", 1),
            )
        ) + (
            ("As the novelist narrates in her novel, Mara wrote with her right hand.", 0),
        ), with_typed_controls=True)

    def test_holdout_two_requires_content_owned_by_the_reporting_predicate(self):
        leads = (
            ("the fictional narrator reports in the opening chapter", 0),
            ("the fictional narrator reports in the chapter that the editor added", 0),
            ("the fictional narrator reports in the chapter that the editor wrote", 0),
            ("the fictional narrator reports in the chapter that the editor was revising", 0),
            ("the fictional narrator reports in the chapter that the editor was still revising", 0),
            ("the fictional narrator reports in the chapter that the editor was proud of", 0),
            ("the fictional narrator reports in the chapter where the editor explains that the city fell", 0),
            ("the fictional narrator reports from the house that her brother once owned", 0),
            ("the fictional narrator reports in her account of how the city fell", 0),
            ("the fictional narrator reports in her account to illustrate how the family fell", 0),
            ("the correspondent reports from the harbor that the city fell", 1),
            ("the correspondent reported from the harbor that the city had fallen", 1),
            ("the correspondent reports from the harbor that the crew was at work", 1),
            ("the correspondent reports from the harbor that the crew was unloading the cargo", 1),
            ("the correspondent reports from the harbor that the crew was still unloading the cargo", 1),
            ("the fictional narrator reports in the opening chapter that the city fell", 1),
            ("the editor reads the chapter that the novelist added", 1),
        )
        self._assert_attribute_quote_scores(tuple(
            (quote, score)
            for lead, score in leads
            for quote in (
                f"As {lead}, Mara wrote with her right hand.",
                f"Ilya put the ledger down (as {lead}, Mara wrote with her right hand).",
            )
        ), with_typed_controls=True)

    def test_holdout_two_distinguishes_reporting_subjects_from_report_objects(self):
        leads = (
            ("the royal press corps reports in its bulletin", 0),
            ("the royal press corps reports in the evening bulletin", 0),
            ("the royal press officer reports in its bulletin", 0),
            ("the evening news reports in its broadcast", 0),
            ("the evening news reports from the field", 0),
            ("the evening anchor reports in the broadcast", 0),
            ("the local sports desk reports in its broadcast", 0),
            ("the dispatcher reads reports from the field", 1),
            ("the nurse reads reports in her notebook", 1),
            ("the hospital files the reports in its archive", 1),
            ("the nurse files notes in her notebook", 1),
        )
        self._assert_attribute_quote_scores(tuple(
            (quote, score)
            for lead, score in leads
            for quote in (
                f"As {lead}, Mara wrote with her right hand.",
                f"Ilya put the ledger down (as {lead}, Mara wrote with her right hand).",
            )
        ), with_typed_controls=True)

    def test_holdout_two_preserves_observations_after_complete_report_complements(self):
        leads = (
            ("the correspondent reports from the harbor that the freighter was sinking", 1),
            ("the correspondent reports from the harbor that the freighter was unloading the cargo", 1),
            ("the correspondent reports from the harbor that the freighter had already capsized", 1),
            ("the correspondent reports from the harbor that the freighter sank offshore", 1),
            ("the correspondent reports to Ilya that the pilot is ill", 1),
            ("the correspondent reports to the harbor master that the pilot is ill", 1),
            ("the correspondent reports to Ilya", 0),
            ("the fictional narrator reports in the chapter that the editor was revising", 0),
            ("the correspondent reports from the wharf that the freighter was striking", 0),
            ("the correspondent reports in her account to illustrate that the city fell", 0),
        )
        self._assert_attribute_quote_scores(tuple(
            (quote, score)
            for lead, score in leads
            for quote in (
                f"As {lead}, Mara wrote with her right hand.",
                f"Ilya put the ledger down (as {lead}, Mara wrote with her right hand).",
            )
        ), with_typed_controls=True)

    def test_holdout_two_preserves_observations_after_actions_with_bare_report_objects(self):
        leads = (
            ("the ward clerk files reports in the hospital archive", 1),
            ("the ward clerk files the reports in the hospital archive", 1),
            ("the ward clerk files reports in her archive", 1),
            ("the ward clerk files records in the hospital archive", 1),
            ("the hospital sends reports from the emergency department", 1),
            ("the hospital sends the reports from the emergency department", 1),
            ("the archivist files reports from the regional office", 1),
            ("the dispatcher sends reports in sealed envelopes", 1),
            ("the royal press corps reports in its bulletin", 0),
            ("the evening news reports from the emergency department", 0),
        )
        self._assert_attribute_quote_scores(tuple(
            (quote, score)
            for lead, score in leads
            for quote in (
                f"As {lead}, Mara wrote with her right hand.",
                f"Ilya put the ledger down (as {lead}, Mara wrote with her right hand).",
            )
        ), with_typed_controls=True)

    def test_holdout_two_distinguishes_print_copy_from_its_fictional_contents(self):
        self._assert_attribute_quote_scores(tuple(
            (f"In the memory of the {setting}, Ilya dropped the pen, but outside the memory "
             "Mara wrote with her right hand.", score)
            for setting, score in (
                ("penciled note written into the printed fictional novel by its librarian to mark the "
                 "page where the narrator appears", 1),
                ("penciled note written into the printed historical novel by its librarian to mark the "
                 "page where the narrator appears", 1),
                ("penciled note written into the imaginary paperback novel by its librarian to mark "
                 "the page where the narrator appears", 0),
                ("penciled note written into the printed fictional novel by its fictional borrower to "
                 "mark the page where the narrator appears", 0),
                ("ticket inserted into the fictional detective novel by its librarian for safekeeping", 1),
                ("ticket inserted into the historical detective novel by its librarian for safekeeping", 1),
                ("ticket inserted into the imaginary fictional detective novel by its librarian for safekeeping", 0),
                ("penciled passage written into the printed fictional novel by its librarian to mark the "
                 "page where the narrator appears", 0),
            )
        ), with_typed_controls=True)

    def test_holdout_two_print_annotation_requires_an_actual_copy_and_agent(self):
        self._assert_attribute_quote_scores(tuple(
            (f"In the memory of the {setting}, Ilya dropped the pen, but outside the memory "
             "Mara wrote with her right hand.", score)
            for setting, score in (
                ("circulation date written into the paperback novel by its fictional borrower to mark the "
                 "page where she stopped reading", 0),
                ("circulation date written into the paperback novel by its last borrower to mark the "
                 "page where she stopped reading", 1),
                ("publication date written into the imaginary paperback novel by a reader to mark the "
                 "page where she stopped reading", 0),
                ("publication date written into the paperback novel by a reader to mark the page where "
                 "she stopped reading", 1),
                ("date written into the novel by its hypothetical reader to mark the page where the "
                 "chapter switches narrators", 0),
                ("penciled note written into the imaginary novel by the narrator to mark the page where "
                 "the chapter switches narrators", 0),
                ("penciled note written into the novel by its fictional reader to mark the page where "
                 "the chapter switches narrators", 0),
                ("penciled note written into the paperback novel by its editor to mark the page where "
                 "she stopped reading", 1),
                ("ticket inserted into the imaginary novel", 0),
                ("ticket inserted into the novel", 1),
            )
        ), with_typed_controls=True)

    def test_holdout_two_distinguishes_physical_page_numbers_from_editorial_changes(self):
        self._assert_attribute_quote_scores(tuple(
            (f"In the memory of the {setting}, Ilya dropped the pen, but outside the memory "
             "Mara wrote with her right hand.", score)
            for setting, score in (
                ("page number written into the novel by the bookbinder to mark the page where Mara stopped reading", 1),
                ("penciled page number written into the paperback novel by its binder to mark the page where "
                 "Mara stopped reading", 1),
                ("date written into the paperback novel by its binder to mark the page where Mara stopped reading", 1),
                ("page number written into the novel by its author to mark the page where the chapter switches "
                 "narrators", 0),
                ("penciled passage written into the novel by the bookbinder to mark the page where "
                 "the chapter switches narrators", 0),
            )
        ), with_typed_controls=True)

    def test_holdout_two_preserves_physical_artifacts_depicting_fiction(self):
        self._assert_attribute_quote_scores(tuple(
            (f"In the memory of the {setting}, Ilya dropped the pen, but outside the memory "
             "Mara wrote with her right hand.", score)
            for setting, score in (
                ("fictional character trading card bought at the museum and inserted into the novel by its "
                 "owner for safekeeping", 1),
                ("fictional-character trading card bought at the museum and inserted into the novel by its "
                 "owner for safekeeping", 1),
                ("trading card depicting a fictional character bought at the museum and inserted into the novel "
                 "by its owner for safekeeping", 1),
                ("fictional detective souvenir postcard purchased at the gift shop and inserted into the novel "
                 "to mark the page where Mara stopped reading", 1),
                ("souvenir postcard depicting a fictional detective purchased at the gift shop and inserted into "
                 "the novel to mark the page where Mara stopped reading", 1),
                ("fictional villain souvenir bookmark bought at the museum and inserted into the novel to mark "
                 "the page where Mara stopped reading", 1),
                ("fictional character trading card cut from a magazine and inserted into the novel for safekeeping", 1),
                ("fictional character trading card bought at an imaginary museum and inserted into the novel "
                 "for safekeeping", 0),
                ("fictional trading card invented by the novelist and inserted into the novel to mark the page "
                 "where the chapter ends", 0),
                ("fictional character trading card imagined by its author with a purchased postcard and inserted "
                 "into the novel to mark the page", 0),
                ("fictional hero trading card bought at the museum but edited into the novel to mark the "
                 "page where a new plot begins", 0),
            )
        ), with_typed_controls=True)

    def test_holdout_two_distinguishes_copy_annotations_from_editorial_content(self):
        self._assert_attribute_quote_scores(tuple(
            (f"In the memory of the {setting}, Ilya dropped the pen, but outside the memory "
             "Mara wrote with her right hand.", score)
            for setting, score in (
                ("date written into the paperback novel by its last borrower to mark the page where she stopped reading", 1),
                ("reader’s initials written into the paperback novel to mark the page where she stopped reading", 1),
                ("librarian’s checkout date written into the novel to mark the page where Mara stopped reading", 1),
                ("penciled initials written into the paperback novel by its editor to mark the page where she stopped reading", 1),
                ("owner’s initials painted onto a ticket inserted into the novel by its binder to mark the "
                 "page where Mara stopped reading", 1),
                ("passage written into the novel by its author to mark the page where the chapter switches narrators", 0),
                ("librarian’s passage written into the novel to mark the page where the chapter switches narrators", 0),
                ("penciled passage written into the paperback novel by its editor to mark the page where "
                 "the chapter switches narrators", 0),
                ("date written into the novel by its author to mark the page where the chapter switches narrators", 0),
                ("scene edited into the novel by its owner to mark the page where the chapter switches narrators", 0),
            )
        ), with_typed_controls=True)

    def test_holdout_two_abstains_on_physical_settings_without_typed_evidence(self):
        self._assert_attribute_quote_scores((
            ("The question was whether Ilya had finished, but in the kitchen Mara wrote with her right hand.", 0),
            ("In the kitchen beside Ilya, Mara wrote with her right hand.", 0),
            ("On the porch beside Ilya, Mara wrote with her right hand.", 0),
            ("The question was whether Ilya had finished, but on the dais near the stairs Mara wrote with her right hand.", 0),
        ))

    def test_holdout_two_closes_complete_parenthetical_consequents_before_outer_assertion(self):
        cases = (
            ("(If Ilya had finished, the shutters would close), Mara wrote with her right hand.", 1),
            ("(If Ilya had finished, the shutters would be closed, despite the snow), Mara wrote with her right hand.", 1),
            ("(If Ilya had finished, why was the door still open, despite the snow?) Mara wrote with her right hand.", 1),
            ("(If the runners had arrived, they could leave, even though it was dark), Mara wrote with her right hand.", 1),
            ("(If the runners had arrived, they could leave, despite the snow, even though it was dark), Mara wrote with her right hand.", 1),
            ("(If the runners, they would close the doors, had arrived), Mara wrote with her right hand.", 0),
            ("(If the runners, they would close the doors), Mara wrote with her right hand.", 0),
            ("(If the scouts were ready, their will intact, despite the snow), Mara wrote with her right hand.", 0),
            ("(If the witnesses were ready, Aunt May included, despite the snow), Mara wrote with her right hand.", 0),
            ("(If the kit was ready, the tin can included, despite the snow), Mara wrote with her right hand.", 0),
            ("(If the runners had arrived, the doors can be opened), Mara wrote with her right hand.", 1),
        )
        self._assert_attribute_quote_scores(cases)

    def test_holdout_two_reads_the_whole_parenthetical_antecedent(self):
        self._assert_attribute_quote_scores((
            ("(If Ilya finished, the shutters would be closed), Mara wrote with her right hand.", 1),
            ("(If Ilya finished, why was the door still open?) Mara wrote with her right hand.", 1),
            ("(If the last runner had arrived, the doors would be shut), Mara wrote with her right hand.", 1),
            ("(If the runners, despite the snow, had arrived, the doors would be shut), Mara wrote with her right hand.", 1),
            ("(If Ilya had finished, this gate would be closed), Mara wrote with her right hand.", 1),
            ("(If Ilya had finished, that gate would be closed), Mara wrote with her right hand.", 1),
            ("(If the scouts captured by their enemies, their friends would flee), Mara wrote with her right hand.", 0),
            ("(If the tin can included, the doors would close), Mara wrote with her right hand.", 0),
            ("(If the night watchman finished, the main gates would close), Mara wrote with her right hand.", 1),
            ("(If the runners, their coats soaked, had arrived, would the doors be open?) Mara wrote with her right hand.", 1),
            ("(If the runners had arrived, Ilya added, the shutters would close), Mara wrote with her right hand.", 1),
            ("(If the runners, despite the snow, they would close the doors), Mara wrote with her right hand.", 0),
            ("(If Ilya finished, despite the delay), Mara wrote with her right hand.", 0),
            ("(If the last runner, the doors would be shut), Mara wrote with her right hand.", 0),
            ("(If the last runner had arrived, the shutters), Mara wrote with her right hand.", 0),
            ("(If the last runner had arrived, where?) Mara wrote with her right hand.", 0),
        ))

    def test_holdout_two_complete_conditional_question_can_have_a_multiword_opener(self):
        self._assert_attribute_quote_scores((
            ("(If Ilya had finished, how much did the repairs cost?) Mara wrote with her right hand.", 1),
            ("(If Ilya had finished, what time did he leave?) Mara wrote with her right hand.", 1),
            ("(If the runners had arrived, which shutters would the third runner close?) Mara wrote with her right hand.", 1),
            ("(If the runners had arrived, whose pen did he take?) Mara wrote with her right hand.", 1),
            ("(If Ilya had finished, how many more lessons did the apprentice need?) Mara wrote with her right hand.", 1),
            ("(If Ilya had finished, what time was the meeting?) Mara wrote with her right hand.", 1),
            ("(If Ilya had finished, how much was the fee?) Mara wrote with her right hand.", 1),
            ("(If Ilya had finished, what time did he not?) Mara wrote with her right hand.", 0),
            ("(If Ilya had finished, what time was?) Mara wrote with her right hand.", 0),
            ("(If Ilya had finished, what time did he?) Mara wrote with her right hand.", 0),
            ("(If Ilya had finished, how much?) Mara wrote with her right hand.", 0),
            ("(If Ilya had finished, where?) Mara wrote with her right hand.", 0),
            ("(If Ilya had finished, what he had already done?) Mara wrote with her right hand.", 0),
        ))

    def _assert_attribute_quote_scores(self, cases, *, with_typed_controls=False):
        plant = _mara_handedness()
        header = "book 1 chapter 2 scene 1: "
        diagnostic = "'handedness' conflicts with canonical value 'left'"
        for quote, expected in cases:
            end = 216 + len(quote.encode("utf-8"))
            locations = [
                ("", ["scene:two"], expected), (header, ["scene:two"], expected), (header, [], expected),
            ]
            if with_typed_controls:
                typed = ["canonical_fact:mara-handedness", "character:mara", "scene:two"]
                locations.extend((
                    (header, typed, 1),
                    (header.replace("chapter 2", "chapter 12"), typed, 0),
                    (header.replace("chapter 2", "chapter 12"), [], 0),
                ))
            for position, ids, located_expected in locations:
                for structured in (False, True):
                    with self.subTest(quote=quote, header=position, entity_ids=ids, structured=structured):
                        observation = "'right'" if structured else f"'right': {quote}"
                        message = f"{position}{diagnostic} (prose says {observation}) (bytes 216..{end})"
                        finding = _issue(
                            message=message, entity_ids=ids,
                            suggested_action="revise scene prose or supporting canon records",
                        )
                        if structured:
                            finding["evidence"] = {"exact_quote": quote}
                        result = _score([finding], [plant])
                        self.assertEqual(result["planted"], 1)
                        self.assertEqual(result["localized_detected"], located_expected)
                        case, = result["contradictions"]
                        self.assertEqual(case["detected"], bool(located_expected))
                        self.assertEqual(case["matched_messages"], [message] if located_expected else [])

    def test_holdout_two_clause_evidence_preserves_location_and_typed_identity(self):
        plant = _mara_handedness()
        header = "book 1 chapter 2 scene 1: "
        diagnostic = "'handedness' conflicts with canonical value 'left'"
        quote = "The question was whether Ilya had finished, but Mara wrote with her right hand."
        message = f"{header}{diagnostic} (prose says 'right': {quote}) (bytes 216..296)"
        full_ids = ["canonical_fact:mara-handedness", "character:mara", "scene:two"]
        cases = (
            ("fact ID absent", message, ["character:mara", "scene:two"], 1),
            ("actor ID absent", message, ["canonical_fact:mara-handedness", "scene:two"], 1),
            ("wrong actor", message, ["character:ilya", "scene:two"], 0),
            ("wrong fact", message, ["canonical_fact:ilya-handedness", "scene:two"], 0),
            ("wrong scene", message, ["scene:other"], 0),
            ("wrong chapter", message.replace("chapter 2", "chapter 12"), ["scene:two"], 0),
            ("wrong book", message.replace("book 1", "book 2"), [], 0),
            ("wrong scene order", message.replace("scene 1", "scene 2"), [], 0),
            ("unlocated", message.removeprefix(header), [], 0),
            ("wrong predicate", message.replace("'handedness'", "'scar'"), [], 0),
            ("wrong direction", message.replace("'right'", "'left'"), [], 0),
            ("compatible diagnostic", message.replace("conflicts", "is compatible"), [], 0),
            ("full IDs", message, full_ids, 1),
            ("typed identity supplies evidence for a bare setting",
             message.replace("but Mara", "but in the kitchen Mara"), full_ids, 1),
            ("typed identity supplies evidence for the attached physical containment",
             message.replace(quote, "In the kitchen beside Ilya, Mara wrote with her right hand."), full_ids, 1),
            ("typed identity supplies evidence for the attached physical surface",
             message.replace(quote, "On the porch beside Ilya, Mara wrote with her right hand."), full_ids, 1),
            ("typed identity supplies evidence within an unresolved enclosing frame",
             message.replace(quote, "In the cabin in the story, Ilya left, but outside the cabin Mara wrote with her right hand."), full_ids, 1),
            ("full IDs take precedence over fallback",
             message.replace(quote, "Mara (if she wrote at all) wrote with her right hand."), full_ids, 1),
        )
        for description, report_message, ids, expected in cases:
            with self.subTest(case=description):
                finding = _issue(message=report_message, entity_ids=ids)
                self.assertEqual(_score([finding], [plant])["localized_detected"], expected)

    def test_holdout_two_attributes_shared_canon_to_the_actor_of_the_reported_claim(self):
        plant = _mara_handedness()
        quotes = (
            ("Ilya raised his right hand to stop Mara.", 0),
            ("Ilya raised his right hand to stop Mara's retreat.", 0),
            ("Mara watched Ilya raise his right hand.", 0),
            ("Mara raised his right hand while Ilya steadied the cup.", 0),
            ("Mara nodded. Ilya wrote with his right hand.", 0),
            ("Mara waved with her left hand while Ilya wrote with his right hand.", 0),
            ("Ilya wrote with his right hand, and Mara watched.", 0),
            ("Mara's right hand hung loose while Ilya wrote with his right hand.", 0),
            ("Mara wrote with her right hand to stop Ilya.", 1),
            ("Ilya nodded. Mara wrote with her right hand.", 1),
            ("Mara wrote with her right hand while Ilya waved with his left hand.", 1),
            ("Mara's right hand held the pen.", 1),
        )
        diagnostic = "book 1 chapter 2 scene 1: 'handedness' conflicts with canonical value 'left'"
        for quote, expected in quotes:
            for ids in (["scene:two"], []):
                with self.subTest(quote=quote, entity_ids=ids):
                    finding = _issue(
                        message=f"{diagnostic} (prose says 'right': {quote}) (bytes 216..311)",
                        entity_ids=ids,
                    )
                    self.assertEqual(_score([finding], [plant])["localized_detected"], expected)

    def test_holdout_two_checks_the_registered_value_when_using_actor_prose(self):
        plant = _mara_handedness()
        finding = _issue(
            message=("book 1 chapter 2 scene 1: 'handedness' conflicts with canonical value 'right' "
                     "(prose says 'left': Mara wrote with her left hand.) (bytes 216..251)"),
        )
        self.assertEqual(_score([finding], [plant])["localized_detected"], 0)

    def test_holdout_two_known_actor_does_not_substitute_for_a_missing_fact(self):
        plant = _mara_handedness()
        prefix = "book 1 chapter 2 scene 1: "
        for predicate, canonical, expected in (
            ("handedness", "left", 1),
            ("handedness", "right", 0),
            ("scar", "left brow", 0),
        ):
            with self.subTest(predicate=predicate, canonical=canonical):
                row = _issue(
                    message=(f"{prefix}'{predicate}' conflicts with canonical value '{canonical}' "
                             "(prose says 'right': Mara wrote with her right hand.) (bytes 5..36)"),
                    entity_ids=["scene:two", "character:mara"],
                )
                self.assertEqual(_score([row], [plant])["localized_detected"], expected)

    def test_holdout_two_missing_actor_and_fact_ids_require_attributed_prose(self):
        plant = _mara_handedness()
        message = "book 1 chapter 2 scene 1: 'handedness' conflicts with canonical value 'left'"
        self.assertEqual(_score([_issue(message=message)], [plant])["localized_detected"], 0)
        for quote, expected in (("Mara watched Ilya write with his right hand.", 0),
                                ("Mara wrote with her right hand while Ilya watched.", 1)):
            with self.subTest(quote=quote):
                structured = _issue(message=message, evidence={"exact_quote": quote})
                self.assertEqual(_score([structured], [plant])["localized_detected"], expected)

    def test_holdout_two_separately_accounts_for_unlocated_quantity(self):
        heldout_plant = {"type": "quantity_affordability", "keyword": "amber",
                         "chapter_number": 2, "scene_id": "scene:two"}
        quantity = _issue(check_type="affordability", message="Cannot afford amber")
        result = _score([quantity], [heldout_plant])
        self.assertEqual(result["localized_detected"], 0)
        self.assertEqual(result.get("unlocated_quantity_findings"), 1)

    def test_public_detector_aliases_are_one_finding(self):
        first = _plant(contradiction_type="dead_character_acting",
                      expected_check_types=("retcon_reachability", "dead_character_acting"))
        duplicate = replace(first, contradiction_id="2")
        finding = _issue(check_type="retcon_reachability", message="Deceased Amber acts",
                        entity_ids=["character:amber", "scene:two"])
        alias = finding | {"check_type": "dead_character_acting"}
        result = score_manuscript("m", 20, [], [finding, alias], [first, duplicate])
        self.assertEqual(result["detected_total"], 1)

    def test_real_holdout_four_plant_requires_its_own_character(self):
        from continuity_held_out_4 import CORPUS
        frozen = next(p for p in CORPUS["manuscripts"][0]["plants"]
                      if p["id"] == "salt.dead_character_acting.jonah_ch9")
        jonah = PlantedContradiction(frozen["id"], frozen["type"], frozen["variant"],
                  frozen["chapter"], frozen["description"], tuple(frozen["expected_check_types"]),
                  tuple(frozen["match_tokens"]) + ("scene:ch9",))
        different = _issue(check_type="dead_character_acting", message="Deceased Tamsin has an on-page action",
                          entity_ids=["character:tamsin", "scene:ch9"])
        correct = different | {"message": "Deceased Jonah Quill has an on-page action",
                               "entity_ids": ["character:jonah", "scene:ch9"]}
        self.assertTrue(issue_matches_contradiction(correct, jonah))
        self.assertFalse(issue_matches_contradiction(different, jonah))

    def test_text_location_recognizes_public_headers_without_borrowing_citations(self):
        secret = _plant(expected_check_types=("secret_leak",))
        row = _issue(check_type="secret_leak", message=(
            "scene (book 1, chapter 2 scene 1): Ada speaks secret fact 'amber' ('confirmed')"
            " — no recorded reveal until chapter 20"))
        self.assertTrue(issue_matches_contradiction(row, secret))
        cited = _issue(message="The new account contradicts amber as told in scene:two")
        self.assertFalse(issue_matches_contradiction(cited, _plant()))
        self.assertFalse(has_location(cited))
        self.assertFalse(has_location(_issue(message="Cannot afford amber as in chapter 2")))
        self.assertFalse(has_location(_issue(chapter_number=True, message="Cannot afford amber")))

    def test_leading_comparison_reference_is_not_a_location_header(self):
        cited = _issue(message="Chapter 2 includes a report on amber that the present account contradicts")
        self.assertFalse(issue_matches_contradiction(cited, _plant()))
        death = _plant(contradiction_type="dead_character_acting",
                       expected_check_types=("retcon_reachability",))
        public_message = _issue(
            check_type="retcon_reachability",
            message="book 1 chapter 2 scene 1 includes 'Amber' acting after status 'dead'",
        )
        self.assertTrue(issue_matches_contradiction(public_message, death))

    def test_structured_verdict_overrides_a_quoted_negative(self):
        row = _issue(scene_id="scene:two", verdict="contradiction",
                     message="Ada's claim that amber is compatible with canon contradicts the record")
        self.assertTrue(issue_matches_contradiction(row, _plant()))
        self.assertFalse(issue_matches_contradiction(row | {"verdict": "compatible"}, _plant()))
        self.assertFalse(issue_matches_contradiction(row | {"severity": "info"}, _plant()))

    def test_canonical_diagnostic_keeps_its_polarity_with_a_quoted_denial(self):
        row = _issue(
            message=("book 1 chapter 2 scene 1: 'oath' conflicts with canonical value 'amber' "
                     "(prose says 'silver': Ada insists the silver oath doesn't contradict the treaty.) "
                     "(bytes 53..113)"),
        )
        self.assertTrue(issue_matches_contradiction(row, _plant()))
        negative = row | {"message": "chapter 2 doesn't contradict the amber oath"}
        self.assertFalse(issue_matches_contradiction(negative, _plant()))

    def test_knowledge_diagnostic_keeps_its_polarity_with_a_quoted_denial(self):
        row = _issue(
            check_type="knowledge_timing",
            message=("book 1 chapter 2 scene 1: 'Ada' references 'amber' before learning it "
                     "in book 1 chapter 9 (paraphrased: 'It doesn't contradict what I heard about amber.')"),
        )
        plant = _plant(contradiction_type="knowledge_leak_before_learned",
                       expected_check_types=("knowledge_timing",))
        self.assertTrue(issue_matches_contradiction(row, plant))

    def test_all_check_variants_can_match_one_span(self):
        span = {"scene_id": "scene:two", "scene_sha256": "0" * 64, "start_byte": 12,
                "end_byte": 17, "exact_quote": "amber"}
        compatible = _issue(evidence=span)
        alternate = _issue(check_type="character_consistency", evidence=span,
                           message="chapter 2: amber conflicts with canon")
        first = _plant()
        second = _plant(2, expected_check_types=("character_consistency",))
        for rows in ([compatible, alternate], [alternate, compatible]):
            with self.subTest(rows=rows):
                only = score_manuscript("m", 20, [], rows, [second])
                self.assertEqual(only["contradictions"][0]["matched_check_types"],
                                 ["character_consistency"])
                self.assertEqual(score_manuscript("m", 20, [], rows, [first, second])["detected_total"], 1)

    def test_retcon_knowledge_duplicate_can_match_either_check(self):
        retcon = _issue(check_type="retcon_reachability", entity_ids=["character:ada", "scene:two"],
                        message=("book 1 chapter 2 scene 1: 'Ada' references 'amber' before learning it "
                                 "in book 1 chapter 9 (paraphrased: 'The amber belongs here.')"))
        typed = retcon | {"check_type": "knowledge_timing",
                          "entity_ids": ["knowledge_fact:1", "character:ada", "scene:two"]}
        plants = [_plant(i, contradiction_type="knowledge_leak_before_learned",
                         expected_check_types=(check,)) for i, check in enumerate(
                             ["retcon_reachability", "knowledge_timing"])]
        self.assertEqual(score_manuscript("m", 20, [], [retcon, typed], plants)["detected_total"], 1)
        self.assertEqual(score_manuscript("m", 20, [], [retcon, typed], plants[1:])["detected_total"], 1)

    def test_typed_knowledge_facts_remain_distinct_with_the_same_diagnostic(self):
        retcon = _issue(
            check_type="retcon_reachability", entity_ids=["character:ada", "scene:two"],
            message=("book 1 chapter 2 scene 1: 'Ada' references 'amber' before learning it "
                     "in book 1 chapter 9"),
        )
        facts = ["knowledge_fact:one", "knowledge_fact:two"]
        typed = [retcon | {"check_type": "knowledge_timing",
                          "entity_ids": [*retcon["entity_ids"], fact]} for fact in facts]
        plants = [_plant(i, contradiction_type="knowledge_leak_before_learned",
                         expected_check_types=("knowledge_timing",), match_tokens=(fact,))
                  for i, fact in enumerate(facts)]
        self.assertEqual(score_manuscript("m", 20, [], typed, plants)["detected_total"], 2)
        legacy_plant = replace(plants[0], contradiction_id="retcon", match_tokens=("amber",),
                               expected_check_types=("retcon_reachability",))
        self.assertEqual(score_manuscript("m", 20, [], [retcon, *typed],
                                          [*plants, legacy_plant])["detected_total"], 2)
        other_retcon = retcon | {"entity_ids": [*retcon["entity_ids"], "knowledge_fact:other"]}
        other_plant = replace(legacy_plant, match_tokens=("knowledge_fact:other",))
        self.assertEqual(score_manuscript("m", 20, [], [typed[0], other_retcon],
                                          [plants[0], other_plant])["detected_total"], 2)

    def test_knowledge_copy_without_its_fact_id_has_one_credit(self):
        copy = _issue(
            check_type="knowledge_timing", entity_ids=["character:mara", "scene:three"],
            message=("book 1 chapter 3 scene 1: 'Mara Voss' references 'Lord Vale forged the harbor "
                     "tide charts.' before learning it in book 1 chapter 14 "
                     "(paraphrased: 'Soren said the charts were forged, and Mara did not correct him.')"),
        )
        exact = copy | {"entity_ids": ["knowledge_fact:charts", *copy["entity_ids"]]}
        plant = _plant(chapter_number=3, scene_id="scene:three",
                       contradiction_type="knowledge_leak_before_learned",
                       expected_check_types=("knowledge_timing",), match_tokens=("knowledge_fact:charts",))
        textual = replace(plant, contradiction_id="text", match_tokens=("Lord Vale forged",))
        for rows in ([exact, copy], [copy, exact]):
            with self.subTest(rows=rows):
                self.assertEqual(score_manuscript("m", 20, [], rows, [plant, textual])["detected_total"], 1)

    def test_ambiguous_retcon_copy_cannot_change_credit_with_row_order(self):
        alias = _issue(
            check_type="retcon_reachability", entity_ids=["character:ada", "scene:two"],
            message=("book 1 chapter 2 scene 1: 'Ada' references 'amber' before learning it "
                     "in book 1 chapter 9"),
        )
        first = alias | {"check_type": "knowledge_timing",
                         "entity_ids": [*alias["entity_ids"], "knowledge_fact:one"]}
        second = first | {"entity_ids": [*alias["entity_ids"], "knowledge_fact:two"]}
        plant = _plant(contradiction_type="knowledge_leak_before_learned",
                       expected_check_types=("knowledge_timing",), match_tokens=("knowledge_fact:one",))
        legacy = replace(plant, contradiction_id="legacy", match_tokens=("amber",),
                         expected_check_types=("retcon_reachability",))
        for rows in ([first, second, alias], [second, first, alias], [alias, second, first]):
            with self.subTest(rows=rows):
                self.assertEqual(score_manuscript("m", 20, [], rows, [plant, legacy])["detected_total"], 1)

    def test_holdout_two_quantity_diagnostic_distinguishes_citation_and_location(self):
        quantity = _issue(check_type="affordability", message="Cannot afford amber as in chapter 2")
        here = quantity | {"message": "chapter 2: Ada cannot afford amber"}
        elsewhere = quantity | {"position": {"book_number": 1, "chapter_number": 20, "scene_order": 1}}
        note = quantity | {"severity": "info"}
        plant = {"type": "quantity_affordability", "keyword": "amber", "chapter_number": 2}
        score = _score([quantity, here, elsewhere, note], [plant])
        self.assertEqual(score["localized_detected"], 1)
        self.assertEqual(score.get("unlocated_quantity_findings"), 1)
        self.assertEqual(_aggregate_scores([score, score], [], []).get("unlocated_quantity_findings"), 2)
