"""Regression checks for the boundary between a scene writer and a saved book."""

from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import book_experiment as experiment


def digest(text):
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


class ManuscriptTest(unittest.TestCase):
    def setUp(self):
        self.chapters = ["A lamp.\n\nQuite still.", "L’été came."]
        self.compile = {
            "markdown": "## Chapter 1\n\n### Scene 1.1\n\nA lamp.\n\nQuite still.\n\n"
                        "## Chapter 2\n\n### Scene 2.1\n\nL’été came.\n\n",
            "missing_scenes": [], "stub_scenes": [], "word_count": 6, "scene_count": 2,
        }

    def test_compiled_prose_is_exact_including_paragraphs_and_unicode(self):
        experiment.check_manuscript(self.compile, self.chapters)
        for changed in (
            {"scene_count": 3}, {"word_count": 5}, {"missing_scenes": ["1.2"]},
            {"stub_scenes": ["2.1"]}, {"markdown": self.compile["markdown"].replace("1.1", "1.2")},
            {"markdown": self.compile["markdown"].replace("L’été", "L'été")},
            {"markdown": self.compile["markdown"].replace("lamp.\n\n", "lamp.\n")},
        ):
            with self.subTest(change=changed), self.assertRaises(ValueError):
                experiment.check_manuscript({**self.compile, **changed}, self.chapters)
        with self.assertRaises(ValueError):
            experiment.check_manuscript(self.compile, self.chapters[::-1])


class FixtureServer:
    """Model idempotent writes, including losing a reply after the durable save."""

    def __init__(self):
        self.calls = []
        self.saved = {}
        self.lost_reply = False
        self.info = {"name": "spindle", "version": "test"}

    @contextmanager
    def session(self, binary, root):
        yield self.call, self.info

    def call(self, name, /, **data):
        self.calls.append((name, data))
        if name == "create_project":
            return {"project_id": "project:fiction"}
        if name == "create_location":
            return {"location_id": "location:one"}
        if name == "create_character":
            return {"character_id": "character:" + data["name"]}
        if name == "prepare_scene":
            n = data["chapter_number"]
            return {
                "placement": {"book_number": 1, "chapter_number": n, "scene_order": 1},
                "intent": "draft", "preparation_id": f"prep:{n}", "project_id": data["project_id"],
                "branch_id": "branch:one", "context_revision_token": f"context-{n}",
                "dependency_tokens": {"plan": f"chapter-{n}"},
                "scene_purpose": {"scene_summary": f"The rain in chapter {n}."},
            }
        if name == "commit_scene":
            key = data["idempotency_key"]
            if key in self.saved and self.saved[key] != data:
                raise AssertionError("Changed content on retry")
            self.saved[key] = data
            if self.lost_reply:
                self.lost_reply = False
                raise TimeoutError("lost commit reply")
            return {
                "operation_id": key, "dry_run": False, "branch_id": data["branch_id"],
                "chapter_summary_saved": True, "blocking_count": 0,
                "scene_id": f"scene:{data['chapter_number']}",
                "prose": {"sha256": digest(data["full_text"])},
            }
        if name == "compile_manuscript":
            prose = [s["full_text"] for s in self.saved.values()]
            return {
                "scene_count": len(prose), "word_count": sum(len(p.split()) for p in prose),
                "markdown": "".join(f"## Chapter {n}\n\n### Scene {n}.1\n\n{p}\n\n"
                                    for n, p in enumerate(prose, 1)),
                "missing_scenes": [], "stub_scenes": [],
            }
        return {}


class BookExperimentTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.run = self.root / "private-run"
        self.binary = self.root / "server"
        self.binary.write_bytes(b"fixture binary")
        self.server = FixtureServer()
        replacement = patch.object(experiment, "session", self.server.session)
        replacement.start()
        self.addCleanup(replacement.stop)
        self.brief = experiment.briefs()[0]
        self.request = experiment.start(self.run, self.binary, "private-arm", self.brief,
                                        "writer", "high", "W1")

    def response(self, request):
        return {"request_sha256": request["request_sha256"], "writer_id": "W1", "model": "writer",
                "effort": "high", "text": f"Day {request['chapter_number']}.\n\n" + "parole " * 501 + "fin.",
                "summary": "The rain began again."}

    def test_only_scene_preparation_and_matching_request_reach_the_writer(self):
        self.assertEqual(experiment.advance(self.run), self.request)
        self.assertIn("The rain in chapter 1.", json.dumps(self.request))
        self.assertNotIn("private-arm", json.dumps(self.request))
        self.assertNotIn(str(self.binary), json.dumps(self.request))
        response = self.response(self.request)
        for patch_fields in ({"model": "another"}, {"effort": "low"}, {"request_sha256": "a"*64},
                             {"text": "one"}, {"text": "word " * 920}, {"summary": ""}):
            with self.subTest(patch=tuple(patch_fields)), self.assertRaises(ValueError):
                experiment.advance(self.run, {**response, **patch_fields})
            self.assertFalse(self.server.saved)
        next_request = experiment.advance(self.run, response)
        self.assertEqual(next_request["chapter_number"], 2)
        saved = next(iter(self.server.saved.values()))
        self.assertEqual(saved["context_revision_token"], "context-1")
        self.assertEqual(saved["dependency_tokens"], {"plan": "chapter-1"})
        self.assertEqual(saved["authorship"], "assistant")
        self.assertEqual(saved["expected_sha256"], digest(response["text"]))
        with self.assertRaises(ValueError):
            experiment.advance(self.run, response)
        self.assertEqual(len(self.server.saved), 1)
        with self.assertRaises(ValueError):
            experiment.book(self.run)

    def test_interrupted_commit_replays_same_request_once_and_finishes(self):
        self.server.lost_reply = True
        with self.assertRaisesRegex(TimeoutError, "lost commit reply"):
            experiment.advance(self.run, self.response(self.request))
        request = experiment.advance(self.run)
        self.assertEqual(request["chapter_number"], 2)
        self.assertEqual(len(self.server.saved), 1)
        for n in range(2, 1 + len(self.brief["chapters"])):
            self.assertEqual(request["chapter_number"], n)
            request = experiment.advance(self.run, self.response(request))
        self.assertTrue(request["complete"])
        self.assertEqual(experiment.advance(self.run), request)
        self.assertEqual(len(self.server.saved), len(self.brief["chapters"]))
        row = experiment.book(self.run)
        self.assertEqual(row["binary_sha256"], digest("fixture binary"))
        self.assertEqual(row["arm"], "private-arm")
        self.assertEqual(row["chapters"][0], {"number": 1, "text": self.response(self.request)["text"]})
        self.assertEqual(len(row["receipt_sha256"]), 64)
        self.assertEqual(row["model"], "writer")

    def test_changed_binary_and_existing_directory_are_refused(self):
        with self.assertRaises(FileExistsError):
            experiment.start(self.run, self.binary, "private-arm", self.brief, "writer", "high", "W1")
        self.binary.write_bytes(b"a replacement")
        with self.assertRaisesRegex(ValueError, "binary"):
            experiment.advance(self.run, self.response(self.request))
        self.assertFalse(self.server.saved)

    def test_edited_state_is_not_a_valid_receipt(self):
        path = self.run / "state.json"
        content = path.read_text(encoding="utf-8")
        self.assertIn("The rain in chapter 1.", content)
        path.write_text(content.replace("rain", "mist"), encoding="utf-8")
        with self.assertRaises(ValueError):
            experiment.advance(self.run)

    def test_another_submission_cannot_replace_an_interrupted_save(self):
        original = experiment.save
        response = self.response(self.request)
        other = {**response, "text": "Ignored. " + response["text"]}

        def overlap(run, state):
            if state.get("pending") == response:
                with self.assertRaisesRegex(RuntimeError, "in use"):
                    experiment.advance(self.run, other)
            return original(run, state)

        self.server.lost_reply = True
        with patch.object(experiment, "save", overlap):
            with self.assertRaises(TimeoutError):
                experiment.advance(self.run, response)
        self.assertEqual(next(iter(self.server.saved.values()))["full_text"], response["text"])
        self.assertEqual(experiment.advance(self.run)["chapter_number"], 2)
        self.assertEqual(next(iter(self.server.saved.values()))["full_text"], response["text"])

    def test_incomplete_setup_is_not_reseeded_in_the_same_database(self):
        folder = self.root / "retry"
        original = self.server.call
        started = []

        @contextmanager
        def fail_first(binary, root):
            started.append(root)
            def fail(name, /, **args):
                if len(started) == 1 and name == "set_active_project":
                    raise TimeoutError("interrupted setup")
                return original(name, **args)
            yield fail, self.server.info

        with patch.object(experiment, "session", fail_first):
            with self.assertRaises(TimeoutError):
                experiment.start(folder, self.binary, "another", self.brief, "writer", "high", "W1")
            request = experiment.advance(folder)
        self.assertEqual(request["chapter_number"], 1)
        self.assertEqual(len(started), 2)
        self.assertNotEqual(started[0], started[1])
        self.assertTrue(all(workspace.is_relative_to(folder) for workspace in started))

    def test_chapter_headers_and_reused_chapters_are_not_drafts(self):
        first = self.response(self.request)
        for heading in ("## Chapter 88\n\n", "# Interlude\n", "### Scene 4.2\n\n"):
            with self.subTest(heading=heading), self.assertRaisesRegex(ValueError, "heading"):
                experiment.advance(self.run, {**first, "text": heading + first["text"]})
        self.assertFalse(self.server.saved)

    def test_setext_headings_are_rejected_but_separate_scene_breaks_are_prose(self):
        first = self.response(self.request)
        for heading in ("Chapter 88\n==========\n\n", "Interlude\r\n---\r\n\r\n"):
            with self.subTest(heading=heading), self.assertRaisesRegex(ValueError, "heading"):
                experiment.validate_response(experiment.load(self.run),
                                             {**first, "text": heading + first["text"]})
        experiment.advance(self.run, {**first, "text": "The air stilled.\n\n---\n\n" + first["text"]})
        self.assertEqual(len(self.server.saved), 1)

    def test_quoted_markdown_headings_are_rejected(self):
        first = self.response(self.request)
        state = experiment.load(self.run)
        for heading in (
            "> ## Chapter 88\n\n",
            "  > > ### Scene 4.2\r\n\r\n",
            "> Interlude\n> ---\n\n",
            ">> Interlude\n> > ==========\n\n",
        ):
            with self.subTest(heading=heading), self.assertRaisesRegex(ValueError, "heading"):
                experiment.validate_response(state, {**first, "text": first["text"] + "\n\n" + heading})

    def test_html_headings_are_rejected(self):
        first = self.response(self.request)
        state = experiment.load(self.run)
        for heading in (
            "<h2>Chapter 88</h2>",
            "> <H3 id=\"interlude\">Interlude</H3>",
            "<h4\nclass=\"scene\">The last scene</h4>",
        ):
            with self.subTest(heading=heading), self.assertRaisesRegex(ValueError, "heading"):
                experiment.validate_response(state, {**first, "text": first["text"] + "\n\n" + heading})

    def test_plain_reader_banners_and_list_headings_stop_before_commit(self):
        for heading in (
            "Chapter 2",
            "Audience",
            "Book 0123456789ab",
            "- ## Chapter 2",
            "> 1. - ### Scene 4.2",
        ):
            with self.subTest(heading=heading):
                request = experiment.advance(self.run)
                first = self.response(request)
                saved = self.server.saved.copy()
                reply = {**first, "text": heading + "\n\n" + first["text"]}
                with self.assertRaisesRegex(ValueError, "heading"):
                    experiment.advance(self.run, experiment.decode_reply(json.dumps(reply).encode()))
                self.assertEqual(self.server.saved, saved)
                self.assertEqual(experiment.advance(self.run), request)

    def test_literal_markup_and_fenced_code_reach_the_export_unchanged(self):
        first = self.response(self.request)
        literal = (
            "On the screen she could read the code `<h2>`.\n"
            "She copied ``the `<h3>` field`` and compared it with \\<h4>.\n\n"
            "````markdown\n"
            "## Chapter 88\n"
            "<h5>Interlude</h5>\n"
            "```\n"
            "### Scene 4.2\n"
            "````\n\n"
            "> ~~~html\n"
            "> <h6>Appendix</h6>\n"
            "> ~~~\n\n"
        )
        expected = literal + first["text"]
        reply = {**first, "text": expected}
        try:
            request = experiment.advance(self.run, experiment.decode_reply(json.dumps(reply).encode()))
        except ValueError as error:
            self.fail(f"literal code in complete reply was rejected: {error}")
        while not request.get("complete"):
            request = experiment.advance(self.run, self.response(request))
        self.assertEqual(experiment.book(self.run)["chapters"][0]["text"], expected)

    def test_real_headings_after_literal_code_still_stop_before_commit(self):
        first = self.response(self.request)
        for heading in (
            "`literal markup` <h2>Interlude</h2>",
            "`unclosed markup <h2>Interlude</h2>",
            "```html\n<h2>literal</h2>\n```\n\n<h3>Interlude</h3>",
        ):
            with self.subTest(heading=heading), self.assertRaisesRegex(ValueError, "heading"):
                experiment.advance(self.run, {**first, "text": heading + "\n\n" + first["text"]})
        self.assertFalse(self.server.saved)

    def test_ordinary_quotes_punctuation_and_scene_breaks_remain_exact_prose(self):
        first = self.response(self.request)
        text = (
            "“Chapter 88,” she read. The crate was marked #2.\n\n"
            "> The note read: two keys < three locks.\n"
            "> Chapter 2\n"
            "> And the figure &lt;h2&gt; was etched beneath it.\n"
            ">\n"
            "> ---\n\n"
            "She folded it.\n"
            "> ---\n\n"
            "---\n\n"
            "Then she saw the stamp <h2o>.\n\n"
        ) + first["text"]
        next_request = experiment.advance(self.run, {**first, "text": text})
        self.assertEqual(next_request["chapter_number"], 2)
        self.assertEqual(next(iter(self.server.saved.values()))["full_text"], text)

    def test_cli_null_reply_cannot_be_mistaken_for_resume(self):
        import contextlib
        import io

        reply = self.root / "reply.json"
        for invalid in ("null", "[]"):
            reply.write_text(invalid, encoding="utf-8")
            with self.subTest(invalid=invalid), contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaisesRegex(ValueError, "response"):
                    experiment.main(["submit", str(self.run), "--reply", str(reply)])
        self.assertFalse(self.server.saved)
        self.assertEqual(experiment.advance(self.run), self.request)

    def test_cli_rejects_two_request_ids_even_when_last_matches(self):
        import contextlib
        import io

        reply = self.root / "reply.json"
        payload = json.dumps(self.response(self.request))
        reply.write_text('{"request_sha256":"previous",' + payload[1:], encoding="utf-8")
        with contextlib.redirect_stdout(io.StringIO()), self.assertRaisesRegex(ValueError, "duplicate"):
            experiment.main(["submit", str(self.run), "--reply", str(reply)])
        self.assertFalse(self.server.saved)
        self.assertEqual(experiment.advance(self.run), self.request)

    def test_different_response_id_does_not_authorize_the_same_text(self):
        first = self.response(self.request)
        second = self.response(experiment.advance(self.run, first))
        for text in (first["text"], "  ".join(first["text"].split())):
            with self.assertRaisesRegex(ValueError, "already used"):
                experiment.advance(self.run, {**second, "text": text})
        self.assertEqual(len(self.server.saved), 1)
        self.assertEqual(experiment.advance(self.run, second)["chapter_number"], 3)

    def test_server_identity_is_preserved_privately_and_checked_on_resume(self):
        self.assertNotIn("server_info", self.request)
        self.assertEqual(experiment.load(self.run)["server_info"], self.server.info)
        self.server.info["version"] = "different"
        with self.assertRaisesRegex(ValueError, "server identity"):
            experiment.advance(self.run, self.response(self.request))
        self.assertFalse(self.server.saved)

    def test_reply_must_identify_the_assigned_writer(self):
        response = self.response(self.request)
        with self.assertRaisesRegex(ValueError, "writer"):
            experiment.advance(self.run, {**response, "writer_id": "another"})
        self.assertFalse(self.server.saved)

    def test_radio_mystery_identifies_the_apparent_fader_before_the_reveal(self):
        radio = next(b for b in experiment.briefs() if b["id"] == "signal")
        self.assertIn("fader", radio["setting"]["summary"])
        self.assertIn("thinks", radio["chapters"][1]["summary"])


    def test_same_setup_and_independent_identity_for_different_runs(self):
        briefs = experiment.briefs()
        self.assertEqual(len(briefs), 3)
        self.assertEqual(len({b["id"] for b in briefs}), 3)
        self.assertEqual(len({b["genre"] for b in briefs}), 3)
        for brief in briefs:
            self.assertEqual(len(brief["chapters"]), 5)
            self.assertEqual(len(brief["cast"]), 2)
            for actor in brief["cast"]:
                self.assertTrue(actor["voice_profile"]["sentence_structure"])
                self.assertTrue(actor["emotional_profile"]["suppressed"])
            for chapter in brief["chapters"]:
                self.assertTrue(all(chapter[k] for k in ("turn", "purpose", "summary")))
        planned = [kwargs for name, kwargs in self.server.calls if name == "plan_chapter"]
        self.assertEqual(len(planned), 5)
        self.assertEqual(planned[0]["scenes"][0]["purpose"], self.brief["chapters"][0]["purpose"])
        other = experiment.start(self.root / "other", self.binary, "another", self.brief,
                                 "writer", "high", "W1")
        self.assertNotEqual(self.request["request_sha256"], other["request_sha256"])
        with self.assertRaises(ValueError):
            experiment.advance(self.run, self.response(other))

    def test_fixed_outline_and_audience_are_independent_of_product_context(self):
        # A release may lose a chapter turn in its scene preparation. All
        # writers still need the same assignment for a matched-outline trial.
        packet = self.request["preparation"]
        self.assertNotIn(self.brief["chapters"][0]["turn"], json.dumps(packet))
        self.assertEqual(self.request["outline"], self.brief["chapters"])
        self.assertEqual(self.request["audience"], self.brief["audience"])
        self.assertEqual(self.request["genre"], self.brief["genre"])


    def test_bad_commit_and_wrong_preparation_stop_before_export(self):
        original = self.server.call

        def corrupt_receipt(name, /, **args):
            result = original(name, **args)
            if name == "commit_scene":
                result["prose"]["sha256"] = "0" * 64
            return result

        self.server.call = corrupt_receipt
        with self.assertRaisesRegex(ValueError, "receipt"):
            experiment.advance(self.run, self.response(self.request))

        def wrong_slot(name, /, **args):
            result = original(name, **args)
            if name == "prepare_scene":
                result["placement"]["chapter_number"] = 5
            return result

        self.server.call = wrong_slot
        with self.assertRaisesRegex(ValueError, "target"):
            experiment.advance(self.run)
        self.assertEqual(len(self.server.saved), 1)
        with self.assertRaisesRegex(ValueError, "incomplete"):
            experiment.book(self.run)


class ProcessTest(unittest.TestCase):
    def test_stdio_isolates_user_state_and_stops_on_tool_errors(self):
        import os
        import subprocess
        import sys
        source = """
import sys, os, json
for line in sys.stdin:
    msg = json.loads(line)
    if 'id' not in msg:
        continue
    if msg['method'] == 'initialize':
        result = {'serverInfo': {'name': 'spindle-mcp', 'version': 'test'}}
    else:
        name = msg['params']['name']
        if name == 'fail':
            result = {'isError': True, 'content': [{'type': 'text','text': 'expected failure'}]}
        else:
            print(json.dumps({'jsonrpc':'2.0', 'method':'notifications/log'}), flush=True)
            result = {'structuredContent': {'env': dict(os.environ), 'cwd': os.getcwd()}}
    print(json.dumps({'jsonrpc':'2.0', 'id':msg['id'], 'result':result}), flush=True)
"""
        spawn = subprocess.Popen

        def launch(argv, **kwargs):
            return spawn([sys.executable, "-c", source], **kwargs)

        with tempfile.TemporaryDirectory() as folder, patch.dict(os.environ, {
                "SPINDLE_HTTP_ADDR": "forbidden", "SPINDLE_CONFIG": "outside",
                "SPINDLE_AGENT_CONFIG": "outside", "EXPERIMENT_SENTINEL": "outside",
        }), patch("subprocess.Popen", side_effect=launch):
            root = Path(folder).resolve()
            with experiment.session(Path(sys.executable), root) as (call, info):
                self.assertEqual(info["version"], "test")
                result = call("list_skills")
                env = result["env"]
                for name in ("HOME", "USERPROFILE", "SPINDLE_DATA_DIR", "SPINDLE_CONFIG", "TMPDIR"):
                    self.assertTrue(Path(env[name]).resolve().is_relative_to(root), name)
                self.assertTrue(Path(result["cwd"]).resolve().is_relative_to(root))
                self.assertEqual(Path(env["SPINDLE_CONFIG"]).read_bytes(), b"")
                self.assertEqual(env["SPINDLE_TOOL_PROFILE"], "full")
                self.assertNotIn("SPINDLE_HTTP_ADDR", env)
                self.assertNotIn("SPINDLE_AGENT_CONFIG", env)
                self.assertNotIn("EXPERIMENT_SENTINEL", env)
                with self.assertRaisesRegex(RuntimeError, "expected failure"):
                    call("fail")


class ManifestTest(unittest.TestCase):
    def test_manifest_requires_all_matched_runs_and_one_binary_per_arm(self):
        rows = [{
            "arm": arm, "brief_id": brief["id"], "brief_sha256": experiment.fingerprint(brief),
            "binary_sha256": digest(arm), "model": "writer", "effort": "high",
            "protocol_sha256": experiment.fingerprint(experiment.PROTOCOL),
            "receipt_sha256": digest(arm + brief["id"]), "writer_id": arm + brief["id"],
        } for arm in ("alpha", "beta", "gamma") for brief in experiment.briefs()]
        with patch.object(experiment, "book", side_effect=lambda row: row):
            manifest = experiment.manifest(rows)
            self.assertEqual(manifest["arms"], ["alpha", "beta", "gamma"])
            self.assertEqual(len(manifest["books"]), 9)
            for damaged in (rows[:-1], rows + rows[:1], rows[1:] + rows[-1:],
                            [{**r, "binary_sha256": digest("same")} for r in rows],
                            [{**r, "receipt_sha256": digest("same")} for r in rows],
                            [{**r, "writer_id": "same"} for r in rows],
                            [{**rows[0], "model": "another"}] + rows[1:],
                            [{**rows[0], "binary_sha256": digest("new")}] + rows[1:],
                            [{**rows[0], "brief_sha256": digest("edited")}] + rows[1:]):
                with self.subTest(n=len(damaged)), self.assertRaises(ValueError):
                    experiment.manifest(damaged)



class CommandTest(unittest.TestCase):
    def test_cli_preserves_writer_text_and_refuses_to_replace_manifest(self):
        import contextlib
        import io

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            server = FixtureServer()
            binary = root / "binary"
            binary.write_bytes(b"bin")
            result = io.StringIO()
            target = root / "run"
            with patch.object(experiment, "session", server.session), contextlib.redirect_stdout(result):
                experiment.main(["start", str(target), "--binary", str(binary),
                                 "--brief", experiment.briefs()[0]["id"], "--arm", "stock",
                                 "--model", "host", "--effort", "high", "--writer-id", "A1"])
                first = json.loads(result.getvalue())
                text = root / "scene.txt"
                manuscript = "Fog.\n\n" + "word " * 499 + "rose.\n"
                text.write_text(manuscript, encoding="utf-8")
                reply = root / "reply.json"
                payload = {k: first[k] for k in ("request_sha256", "writer_id", "model", "effort")}
                payload.update(text=manuscript, summary="The fog.")
                reply.write_text(json.dumps(payload), encoding="utf-8")
                experiment.main(["submit", str(target), "--reply", str(reply)])
                self.assertEqual(next(iter(server.saved.values()))["full_text"], manuscript)
                with patch.object(experiment, "manifest", return_value={"example": 1}):
                    with self.assertRaises(FileExistsError):
                        experiment.main(["manifest", str(text), str(target)])
                self.assertEqual(text.read_text(encoding="utf-8"), manuscript)
