"""ENG-002 acceptance test against the real TraceDraw engine over stdio."""

import argparse
from contextlib import contextmanager
import hashlib
from itertools import count
import json
import os
from pathlib import Path
from select import select
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory


HERE = Path(__file__).resolve().parent
PROTOCOL = "2024-11-05"


@contextmanager
def connect(binary, profile):
    process = subprocess.Popen(
        [binary, "--mcp"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        env={
            **os.environ,
            "XDG_CONFIG_HOME": str(profile / "config"),
            "XDG_CACHE_HOME": str(profile / "cache"),
            "XDG_DATA_HOME": str(profile / "data"),
        },
    )
    request_ids = count(1)

    def request(method, **params):
        message = {"jsonrpc": "2.0", "method": method, "params": params}
        if method != "notifications/initialized":
            message["id"] = next(request_ids)
        process.stdin.write(json.dumps(message) + "\n")
        process.stdin.flush()
        if "id" not in message:
            return None
        ready, _, _ = select([process.stdout], [], [], 10)
        assert ready, f"No TraceDraw response to {method} within 10 seconds"
        line = process.stdout.readline()
        assert line, f"TraceDraw closed stdout during {method}"
        reply = json.loads(line)
        assert (reply.get("jsonrpc"), reply.get("id")) == ("2.0", message["id"]), reply
        assert "result" in reply and "error" not in reply, reply
        return reply["result"]

    try:
        with process.stdout, process.stdin:
            yield request
    finally:
        request_error = sys.exception()
        try:
            exit_code = process.wait(timeout=10)
        except subprocess.TimeoutExpired as shutdown_error:
            message = f"TraceDraw (PID {process.pid}) did not exit after stdin was closed."
            if request_error is None:
                raise RuntimeError(message) from shutdown_error
            request_error.add_note(message)
    assert exit_code == 0, f"TraceDraw exited with status {exit_code}"


def result_text(result, error=False):
    assert result["isError"] is error, result
    return result["content"][0]["text"]


def verify(request, directory):
    session = request(
        "initialize", protocolVersion=PROTOCOL, capabilities={},
        clientInfo={"name": "grade-eng-002", "version": "0.1.0"},
    )
    server = session["serverInfo"]
    assert (server["name"], session["protocolVersion"]) == ("tracedraw", PROTOCOL), session
    assert "tools" in session["capabilities"], session
    request("notifications/initialized")
    catalog = request("tools/list")
    required = {"open", "new_document", "run_script", "document_info", "undo"}
    missing = required - {tool["name"] for tool in catalog["tools"]}
    assert not missing, f"Required TraceDraw tools unavailable: {sorted(missing)}"
    print(f"TraceDraw {server['version']}, MCP {PROTOCOL}: {', '.join(sorted(required))}")

    def call(name, **arguments):
        return request("tools/call", name=name, arguments=arguments)

    master = HERE / "grade-eng-002-master.svg"
    master_hash = hashlib.sha256(master.read_bytes()).hexdigest()
    working = directory / "grade-eng-002-working.svg"
    shutil.copyfile(master, working)
    plugin = (HERE / "grade-probe.js").read_text(encoding="utf-8")
    run_plugin = plugin + "\nTraceDrawPlugin.commands[0].run();"
    # Test double limited to this call. The document and script engine are real.
    missing_duplicate = """
    (function (ActiveSelection) {
    %s
    })({Count: 1, Item: () => ({Name: 'grade-eng-002-sample'})});
    """ % run_plugin

    initial = json.loads(result_text(call("open", path=str(working))))
    result_text(call("run_script", source="ActiveLayer.Shapes.Item(1).CreateSelection();"))
    original = json.loads(result_text(call("document_info")))
    result_text(call("run_script", source=run_plugin))
    after = call("document_info")
    changed = json.loads(result_text(after))
    assert original["title"] == "grade-eng-002-working", original
    original_page, = original["pages"]
    original_layer, = original_page["layers"]
    sample, = original_layer["objects"]
    assert original["selection"] == [sample["id"]], original
    assert initial["pages"] == original["pages"], original
    assert sample["name"] == "grade-eng-002-sample", sample
    assert sample["bounds_mm"] == {"x0": 20, "x1": 50, "y0": 45, "y1": 60}, sample

    changed_page, = changed["pages"]
    changed_layer, = changed_page["layers"]
    assert changed_page["id"] == original_page["id"], changed_page
    assert changed_layer["id"] == original_layer["id"], changed_layer
    assert len(changed_layer["objects"]) == 2, changed_layer["objects"]
    objects_by_id = {shape["id"]: shape for shape in changed_layer["objects"]}
    original_shape = objects_by_id.pop(sample["id"])
    assert original_shape == sample, changed_layer["objects"]
    duplicate, = objects_by_id.values()
    assert duplicate["bounds_mm"] == {"x0": 65, "x1": 95, "y0": 45, "y1": 60}, duplicate
    assert duplicate["type"] == sample["type"] and duplicate["fill"] == sample["fill"], duplicate
    reject_repeat = call("run_script", source=run_plugin)
    assert "uma única amostra" in result_text(reject_repeat, error=True), reject_repeat
    assert call("document_info") == after
    undone = json.loads(result_text(call("undo")))
    assert undone["pages"] == original["pages"], undone
    print(f"Page {original_page['id']}, layer {original_layer['id']}, "
          f"sample {sample['id']}, duplicate {duplicate['id']}; bounds and undo verified")

    result_text(call("run_script", source="ActiveDocument.ClearSelection();"))
    no_selection = call("document_info")
    assert json.loads(result_text(no_selection))["selection"] == [], no_selection
    reject_no_selection = call("run_script", source=run_plugin)
    assert "Selecione a amostra" in result_text(reject_no_selection, error=True), reject_no_selection
    assert call("document_info") == no_selection

    other = call("new_document", title="Unrelated drawing")
    result_text(other)
    reject_other = call("run_script", source=run_plugin)
    assert "cópia sintética" in result_text(reject_other, error=True), reject_other
    assert call("document_info") == other

    before_missing = call("open", path=str(working))
    result_text(before_missing)
    reject_capability = call("run_script", source=missing_duplicate)
    assert "Duplicação indisponível" in result_text(reject_capability, error=True), reject_capability
    assert call("document_info") == before_missing

    unrelated = directory / "unrelated" / working.name
    unrelated.parent.mkdir()
    unrelated.write_text(
        master.read_text(encoding="utf-8").replace('width="30"', 'width="25"'),
        encoding="utf-8",
    )
    opened_unrelated = json.loads(result_text(call("open", path=str(unrelated))))
    assert opened_unrelated["title"] == original["title"], opened_unrelated
    result_text(call("run_script", source="ActiveLayer.Shapes.Item(1).CreateSelection();"))
    before_unrelated = call("document_info")
    reject_geometry = call("run_script", source=run_plugin)
    assert "Geometria inesperada" in result_text(reject_geometry, error=True), reject_geometry
    assert call("document_info") == before_unrelated
    assert hashlib.sha256(master.read_bytes()).hexdigest() == master_hash
    assert hashlib.sha256(working.read_bytes()).hexdigest() == master_hash
    print(f"Five refusals preserved document state; master and working SVG SHA-256 {master_hash}")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run this acceptance test without -O or PYTHONOPTIMIZE.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tracedraw", help="TraceDraw executable to run in headless MCP mode")
    arguments = parser.parse_args()
    with TemporaryDirectory(prefix="grade-eng-002-") as temporary:
        directory = Path(temporary)
        with connect(arguments.tracedraw, directory / "profile") as request:
            verify(request, directory)
