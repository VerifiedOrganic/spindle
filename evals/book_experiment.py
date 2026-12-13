#!/usr/bin/env python3
"""Compare fixed-outline, host-written books using isolated Spindle MCP binaries.

The host gets the request on stdout. Only the coordinator handles the private
run directory. No provider calls or user workspaces are required.
"""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import threading


PROTOCOL = {
    "version": 1, "min_words": 450, "max_words": 600, "budget_tokens": 6500,
    "instructions": (
        "Write one complete chapter of the original story, as one scene. Follow the fixed "
        "outline in order, the viewpoint, the supplied scene preparation and the reader "
        "contract. Use prior prose for continuity. Realize the current chapter only. "
        "Return manuscript prose without a heading and a separate short factual summary. "
        "Use one draft, with no other tools for creative input. Count words by splitting "
        "on whitespace. The fifth chapter ends the story."
    ),
}


def briefs():
    return json.loads(Path(__file__).with_name("book_briefs.json").read_text(encoding="utf-8"))


def sha(data):
    return hashlib.sha256(data).hexdigest()


def fingerprint(value):
    return sha(json.dumps(value, ensure_ascii=False, sort_keys=True, allow_nan=False,
                          separators=(",", ":")).encode())


def check_manuscript(compiled, chapters):
    """Compare full output, including slot order. Searching for snippets misses substitutions."""
    expected = "".join(f"## Chapter {n}\n\n### Scene {n}.1\n\n{text}\n\n"
                       for n, text in enumerate(chapters, 1))
    if (not chapters or compiled.get("missing_scenes") != [] or compiled.get("stub_scenes") != []
            or compiled.get("scene_count") != len(chapters)
            or compiled.get("word_count") != sum(len(chapter.split()) for chapter in chapters)
            or compiled.get("markdown") != expected):
        raise ValueError("compiled manuscript differs from the complete saved scene sequence")


def save(run, state):
    # A lost reply can be replayed using the same request and idempotency key.
    # Keep the last valid state until the replacement is complete.
    record = {"state": state, "sha256": fingerprint(state)}
    with tempfile.NamedTemporaryFile(dir=run, mode="w", encoding="utf-8", delete=False) as out:
        json.dump(record, out, ensure_ascii=False, indent=2)
        out.flush()
        os.fsync(out.fileno())
    os.replace(out.name, run / "state.json")


def load(run):
    record = json.loads((run / "state.json").read_text(encoding="utf-8"))
    state = record["state"]
    if record["sha256"] != fingerprint(state) or state["protocol"] != PROTOCOL:
        raise ValueError("experiment receipt or writing protocol changed")
    if sha(Path(state["binary"]).read_bytes()) != state["binary_sha256"]:
        raise ValueError("binary changed since the first request")
    return state


def seed(call, brief):
    call("list_skills")
    call("get_reference", name="spindle/setup")
    project = call("create_project", name=brief["title"], project_type="novel",
                   genre=brief["genre"], reader_contract={
                       "promise": brief["promise"], "style_notes": brief["style"],
                       "boundaries": brief["boundaries"],
                   })["project_id"]
    call("set_active_project", project_id=project)
    call("get_writer_state", project_id=project)
    call("get_skill", name="character-creator")
    cast = [call("create_character", project_id=project, **actor)["character_id"]
            for actor in brief["cast"]]
    call("create_relationship", character_a_id=cast[0], character_b_id=cast[1],
         relationship_type=brief["relationship"], initial_trust=60, initial_tension=35,
         dynamics=brief["dynamics"])
    location = call("create_location", project_id=project, **brief["setting"])["location_id"]
    call("get_skill", name="plot-architect")
    for n, chapter in enumerate(brief["chapters"], 1):
        place = dict(project_id=project, book_number=1, chapter_number=n)
        if n > 1:
            call("create_chapter", **place)
        call("set_chapter_outline", **place, content=chapter["turn"],
             beats=[dict(order=1, summary=chapter["turn"], status="planned")])
        call("plan_chapter", **place, pov_character_id=cast[0], synopsis=chapter["summary"],
             scenes=[dict(scene_order=1, character_ids=cast, location_id=location,
                          summary=chapter["summary"], purpose=chapter["purpose"],
                          content_rating="general")])
    return {"project_id": project, "character_ids": cast, "location_id": location}


def start(run, binary, arm, brief, model, effort):
    binary = binary.resolve(strict=True)
    if not all(v.strip() for v in (arm, model, effort)):
        raise ValueError("arm, model and effort are required")
    run.mkdir(mode=0o700)
    state = {"run_id": secrets.token_hex(16), "binary": str(binary),
             "binary_sha256": sha(binary.read_bytes()), "arm": arm, "brief": brief,
             "model": model, "effort": effort, "token_usage": None, "protocol": PROTOCOL,
             "records": []}
    with session(binary, run) as call:
        state["setup"] = seed(call, brief)
        save(run, state)
        return next_request(call, run, state)


def next_request(call, run, state):
    brief = state["brief"]
    project = state["setup"]["project_id"]
    n = len(state["records"]) + 1
    if n > len(brief["chapters"]):
        compiled = call("compile_manuscript", project_id=project, book_number=1,
                        write_to_workspace=False)
        chapters = [record["response"]["text"] for record in state["records"]]
        check_manuscript(compiled, chapters)
        state["compiled"] = compiled
        save(run, state)
        return completion(state)
    call("get_skill", name="scene-writer")
    packet = call("prepare_scene", **state["setup"], book_number=1, chapter_number=n,
                  scene_order=1, intent="draft", budget_tokens=PROTOCOL["budget_tokens"])
    pos = packet["placement"]
    if ((pos["book_number"], pos["chapter_number"], pos["scene_order"]) != (1, n, 1)
            or packet["project_id"] != project or packet["intent"] != "draft"
            or packet.get("scene_id") or packet.get("existing_prose")):
        raise ValueError("unexpected preparation target or occupied slot")
    request = {"protocol": PROTOCOL, "title": brief["title"], "chapter_number": n,
               "outline": [chapter["summary"] for chapter in brief["chapters"]],
               "preparation": packet}
    request["request_sha256"] = fingerprint([state["run_id"], request])
    state["request"] = request
    save(run, state)
    return request


def completion(state):
    return {"complete": True, "word_count": state["compiled"]["word_count"],
            "receipt_sha256": fingerprint(state)}


def validate_response(state, response):
    if (response.get("request_sha256") != state["request"]["request_sha256"]
            or response.get("model") != state["model"]
            or response.get("effort") != state["effort"]):
        raise ValueError("response does not match pending request, model and effort")
    summary, text = response.get("summary"), response.get("text")
    if not isinstance(summary, str) or not summary.strip():
        raise ValueError("missing scene summary")
    if (not isinstance(text, str)
            or not PROTOCOL["min_words"] <= len(text.split()) <= PROTOCOL["max_words"]):
        raise ValueError("scene outside the fixed word budget")


def commit(call, run, state):
    request, response = state["request"], state["pending"]
    packet = request["preparation"]
    text_hash = sha(response["text"].encode())
    summary = response["summary"]
    args = {k: packet[k] for k in ("project_id", "branch_id", "preparation_id",
                                   "context_revision_token", "dependency_tokens")}
    receipt = call("commit_scene", **args, book_number=1, chapter_number=request["chapter_number"],
                   scene_order=1, location_id=state["setup"]["location_id"], authorship="assistant",
                   content_rating="general", full_text=response["text"], summary=summary,
                   expected_sha256=text_hash, chapter_summary={"summary": summary},
                   idempotency_key=request["request_sha256"])
    if (receipt["dry_run"] or receipt["blocking_count"] or not receipt["chapter_summary_saved"]
            or receipt["branch_id"] != packet["branch_id"] or receipt["prose"]["sha256"] != text_hash
            or not receipt["scene_id"] or not receipt["operation_id"]):
        raise ValueError("scene commit receipt disagrees with the accepted response")
    state["records"].append({"request": state.pop("request"), "response": state.pop("pending"),
                             "receipt": receipt})
    save(run, state)


def advance(run, response=None):
    """Once accepted, always replay a pending write before preparing the next scene."""
    state = load(run)
    if response is not None:
        if "pending" in state or "request" not in state:
            raise ValueError("no open request, resume the run first")
        validate_response(state, response)
        state["pending"] = response
        save(run, state)
    if "compiled" in state:
        return completion(state)
    if "request" in state and "pending" not in state:
        return state["request"]
    with session(Path(state["binary"]), run) as call:
        call("set_active_project", project_id=state["setup"]["project_id"])
        if "pending" in state:
            commit(call, run, state)
        return next_request(call, run, state)


def book(run):
    """Only export a complete, closed receipt, with no coordinator paths in the book."""
    state = load(run)
    records, brief = state["records"], state["brief"]
    if "compiled" not in state or len(records) != len(brief["chapters"]):
        raise ValueError("book is incomplete")
    chapters = [row["response"]["text"] for row in records]
    check_manuscript(state["compiled"], chapters)
    return {
        "arm": state["arm"], "brief_id": brief["id"], "audience": brief["audience"],
        "model": state["model"], "effort": state["effort"],
        "binary_sha256": state["binary_sha256"], "brief_sha256": fingerprint(brief),
        "protocol_sha256": fingerprint(PROTOCOL), "receipt_sha256": fingerprint(state),
        "chapters": [{"number": n, "text": text} for n, text in enumerate(chapters, 1)],
    }


def manifest(runs):
    books = [book(run) for run in runs]
    arms = sorted({row["arm"] for row in books})
    expected = {(arm, brief["id"], fingerprint(brief)) for arm in arms for brief in briefs()}
    actual = {(row["arm"], row["brief_id"], row["brief_sha256"]) for row in books}
    if len(arms) != 3 or len(books) != len(expected) or actual != expected:
        raise ValueError("expected one complete book per fixed brief and arm")
    if len({(b["model"], b["effort"], b["protocol_sha256"]) for b in books}) != 1:
        raise ValueError("writer or protocol differs across runs")
    if (len({(b["arm"], b["binary_sha256"]) for b in books}) != len(arms)
            or len({b["binary_sha256"] for b in books}) != len(arms)):
        raise ValueError("each arm must use a single, distinct binary")
    if len({b["receipt_sha256"] for b in books}) != len(books):
        raise ValueError("duplicate receipt")
    return {"schema_version": 1, "arms": arms, "books": books}


def rpc(process, message):
    """A single outstanding request. Bound writes as well as reads, and allow notifications."""
    timeout = threading.Timer(45, process.kill)
    timeout.start()
    try:
        process.stdin.write(json.dumps({"jsonrpc": "2.0", **message}).encode() + b"\n")
        process.stdin.flush()
        if "id" not in message:
            return
        for line in process.stdout:
            response = json.loads(line)
            if response.get("id") != message["id"]:
                continue
            if "error" in response:
                raise RuntimeError(response["error"])
            return response["result"]
        raise RuntimeError(f"MCP stopped or timed out during {message['method']}")
    finally:
        timeout.cancel()


@contextmanager
def session(binary, root):
    """Use only the synthetic project and local defaults, even on an author's machine."""
    root = root.resolve()
    data = root / ".spindle"
    data.mkdir(exist_ok=True)
    home = root / "home"
    temp = home / "tmp"
    temp.mkdir(parents=True, exist_ok=True)
    config = data / "config.toml"
    if not config.exists():
        config.touch()
    if config.read_bytes():
        raise ValueError("the experiment needs an empty isolated configuration")
    env = {
        "PATH": os.defpath, "HOME": str(home), "USERPROFILE": str(home),
        "TMPDIR": str(temp), "TMP": str(temp), "TEMP": str(temp),
        "XDG_CONFIG_HOME": str(home / "config"), "XDG_CACHE_HOME": str(home / "cache"),
        "XDG_DATA_HOME": str(home / "data"), "SPINDLE_DATA_DIR": str(data),
        "SPINDLE_CONFIG": str(config), "SPINDLE_TOOL_PROFILE": "full", "RUST_LOG": "warn",
    }
    if "SYSTEMROOT" in os.environ:
        env["SYSTEMROOT"] = os.environ["SYSTEMROOT"]
    with (root / "server.log").open("ab") as log, subprocess.Popen(
        [str(binary)], cwd=root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=log,
    ) as process:
        counter = 1

        def call(name, /, **arguments):
            nonlocal counter
            counter += 1
            result = rpc(process, {"id": counter, "method": "tools/call",
                                   "params": {"name": name, "arguments": arguments}})
            if result.get("isError"):
                raise RuntimeError(f"{name}: {result.get('content')}")
            if "structuredContent" in result:
                return result["structuredContent"]
            return json.loads(next(block["text"] for block in result["content"]
                                   if block["type"] == "text"))

        try:
            rpc(process, {"id": 1, "method": "initialize", "params": {
                "protocolVersion": "2024-11-05", "capabilities": {},
                "clientInfo": {"name": "spindle-book-evaluation", "version": "1"},
            }})
            rpc(process, {"method": "notifications/initialized", "params": {}})
            yield call
        finally:
            try:
                process.stdin.close()
                process.wait(timeout=10)
            except (subprocess.TimeoutExpired, BrokenPipeError):
                process.kill()
                raise
        if process.returncode:
            raise RuntimeError(f"server exited with {process.returncode}, see server.log")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    begin = commands.add_parser("start", help="seed the supplied binary and issue the first request")
    resume = commands.add_parser("resume", help="recover a lost reply or repeat the open request")
    submit = commands.add_parser("submit", help="save a response and get the next request")
    export = commands.add_parser("manifest", help="write the coordinator-only comparison manifest")
    for cmd in (begin, resume, submit):
        cmd.add_argument("run", type=Path)
    for cmd in (begin, submit):
        cmd.add_argument("--model", required=True)
        cmd.add_argument("--effort", required=True)
    begin.add_argument("--binary", type=Path, required=True)
    begin.add_argument("--brief", required=True, choices=[b["id"] for b in briefs()])
    begin.add_argument("--arm", required=True)
    submit.add_argument("--request", required=True, help="request_sha256 from this chapter")
    submit.add_argument("--text", type=Path, required=True, help="UTF-8 manuscript file")
    submit.add_argument("--summary", required=True, help="short factual scene summary")
    export.add_argument("output", type=Path)
    export.add_argument("runs", type=Path, nargs="+")
    args = parser.parse_args(argv)
    if args.action == "start":
        brief = next(b for b in briefs() if b["id"] == args.brief)
        result = start(args.run, args.binary, args.arm, brief, args.model, args.effort)
    elif args.action == "submit":
        result = advance(args.run, {
            "request_sha256": args.request, "model": args.model, "effort": args.effort,
            "text": args.text.read_bytes().decode("utf-8"), "summary": args.summary,
        })
    elif args.action == "resume":
        result = advance(args.run)
    else:
        data = manifest(args.runs)
        with args.output.open("x", encoding="utf-8") as out:
            json.dump(data, out, indent=2, ensure_ascii=False)
        result = {"written": str(args.output), "book_count": len(data["books"])}
    print(json.dumps(result, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, RuntimeError, subprocess.TimeoutExpired) as error:
        raise SystemExit(str(error)) from error
