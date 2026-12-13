"""Sensitivity of the ordered development input receipt."""

import unittest

import test_continuity_generalization as development


def observed_input(run, prose, *, reverse_roles=False, reveal=3, chapter=2):
    project, speaker, holder, fact = (f"{run}:{entity}" for entity in ("project", "speaker", "holder", "fact"))
    responses = iter([
        {"project_id": project}, {"character_id": speaker}, {"character_id": holder},
        {"canonical_fact_id": fact}, {}, {}, {},
    ])

    class Client:
        def tool(self, name, arguments):
            return next(responses)

    inputs = development.DevelopmentInputs()
    client = Client()
    inputs.tool(client, "create_project", {"name": "Development continuity"})
    inputs.tool(client, "create_character", {"project_id": project, "name": "Leda", "role": "supporting"})
    inputs.tool(client, "create_character", {"project_id": project, "name": "Ewan", "role": "supporting"})
    if reverse_roles:
        speaker, holder = holder, speaker
    inputs.tool(client, "register_canonical_fact", {
        "project_id": project, "subject_id": holder, "key": f"{holder}:route",
        "value_text": "The marked bridge", "secrecy": {"holder_ids": [holder]},
    })
    inputs.tool(client, "save_scene_draft", {"project_id": project, "full_text": prose})
    inputs.tool(client, "record_knowledge", {
        "project_id": project, "character_id": speaker, "secret_of_fact_id": fact,
        "learned_at": {"book_number": 1, "chapter_number": reveal, "scene_order": 1},
    })
    inputs.tool(client, "check_consistency", {
        "project_id": project, "scope": {"start_chapter_number": chapter}, "checks": ["secret_leak"],
    })
    return {"input_sha256": inputs.fingerprint(), "requests": len(inputs.calls)}


class DevelopmentReceipt(unittest.TestCase):
    def test_rejects_equal_count_secret_substitution_and_reordered_variants(self):
        spec = development.FIXTURES["secret"]
        early = observed_input("first", spec["assertion"])
        separate = observed_input("second", spec["separate_statement"])
        case = development.ContinuityGeneralization("test_secret_requires_access")
        case.expected_variants = [early, separate]

        case.assert_variant(1, **early)
        case.assert_variant(2, **separate)
        self.assertEqual(early["requests"], separate["requests"])
        with self.assertRaisesRegex(AssertionError, "variant 1 input fingerprint changed"):
            case.assert_variant(1, **separate)
        with self.assertRaisesRegex(AssertionError, "variant 2 input fingerprint changed"):
            case.assert_variant(2, **early)
        with self.assertRaisesRegex(AssertionError, "variant 1 request count changed"):
            case.assert_variant(1, **(early | {"requests": early["requests"] - 1}))
        case.variant_count = 2
        case.tearDown()
        case.variant_count = 1
        with self.assertRaisesRegex(AssertionError, "ordered development variant count changed"):
            case.tearDown()

    def test_fingerprint_preserves_roles_timing_and_scope_across_generated_ids(self):
        prose = development.FIXTURES["secret"]["assertion"]
        original = observed_input("first", prose)
        self.assertEqual(original, observed_input("fresh", prose))
        for change in ({"reverse_roles": True}, {"reveal": 1}, {"chapter": 3}):
            with self.subTest(change=change):
                altered = observed_input("fresh", prose, **change)
                self.assertEqual(original["requests"], altered["requests"])
                self.assertNotEqual(original["input_sha256"], altered["input_sha256"])

    def test_fingerprint_snapshots_arguments_at_the_request(self):
        class Client:
            def tool(self, name, arguments):
                return {}

        inputs = development.DevelopmentInputs()
        scope = {"start_chapter_number": 2}
        inputs.tool(Client(), "check_consistency", {"scope": scope, "checks": ["secret_leak"]})
        observed = inputs.fingerprint()
        scope["start_chapter_number"] = 3
        self.assertEqual(inputs.fingerprint(), observed)
