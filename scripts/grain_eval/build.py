"""Build two disposable macOS Core test executables from the same base.
Only test visibility and measurements differ from the corresponding production code.
"""

import json
import os
import shutil
import subprocess as sp
import sys
import tempfile
from pathlib import Path

here = Path(__file__).resolve().parent
project = here.parents[1]
out = Path(os.environ.get("GRAIN_OUT", project / "build/grain")).resolve()
out.mkdir(parents=True, exist_ok=True)


def build(arm, root):
    assert arm in ("A", "G")
    with sp.Popen(
        ["git", "archive", sys.argv[1]], cwd=project, stdout=sp.PIPE
    ) as archive:
        sp.run(["tar", "-xf", "-"], stdin=archive.stdout, cwd=root, check=True)
        assert archive.wait() == 0
    src = root / "crates/loppi-core/src"
    if arm == "G":
        for item in ["Cargo.lock", "crates/loppi-core/Cargo.toml"]:
            shutil.copyfile(project / item, root / item)
        shutil.copytree(project / "crates/loppi-core/src", src, dirs_exist_ok=True)

    def edit(file, old, new):
        p = src / file
        s = p.read_text()
        assert s.count(old) == 1, (file, old)
        p.write_text(s.replace(old, new))

    for file in ["task_runtime.rs", "events/workflow.rs"]:
        edit(file, "\nmod tests;", "\npub(crate) mod tests;")
    edit(
        "task_runtime/tests.rs",
        "mod queue_integration;",
        "pub(crate) mod queue_integration;",
    )
    edit(
        "task_runtime/tests/queue_integration.rs",
        "fn isolated_core(",
        "pub(crate) fn isolated_core(",
    )
    with (src / "events/workflow/tests.rs").open("a") as f:
        f.write(
            "\n#[path = "
            + json.dumps(str(here / "runner.rs"))
            + "] pub(crate) mod benchmark;\n"
        )
    prefix = "crate::events::workflow::tests::benchmark::"
    edit(
        "cloud.rs",
        "Ok::<_, Failure>(request.send().await)",
        prefix + 'mark("wire"); Ok::<_, Failure>(request.send().await)',
    )
    edit(
        "cloud.rs",
        "if finish.is_null() {",
        prefix + "received(&finish); if finish.is_null() {",
    )
    # Feed the model actually reported in SSE to both test meters.
    edit(
        "cloud.rs",
        "let mut finish = Value::Null;",
        "let mut finish=Value::Null; let mut response_model=Value::Null;",
    )
    parse = (
        'serde_json::from_str(&data).map_err(|_| "provider_invalid_json".to_owned())?;'
    )
    edit(
        "cloud.rs",
        parse,
        parse + ' if let Some(m)=chunk["model"].as_str(){response_model=json!(m);}',
    )
    edit(
        "cloud.rs",
        '"usage":std::mem::take(observed_usage)',
        '"model":response_model,"usage":std::mem::take(observed_usage)',
    )
    edit(
        "events/workflow.rs",
        "preview.body.push_str(delta);",
        "preview.body.push_str(delta); if !preview.body.trim().is_empty(){"
        + prefix
        + "preview(&preview.body);}",
    )
    if arm == "G":
        edit(
            "cloud/grain.rs",
            "let arguments = decode_json(",
            prefix + 'mark(if Some(name) == submit { "called" } else { "lookup" }); let arguments = decode_json(',
        )
        edit(
            "cloud/grain.rs",
            "Ok(AgentToolResult {",
            prefix + 'mark("executed"); Ok(AgentToolResult {',
        )
        edit(
            "cloud/grain.rs",
            "if valid {",
            "if valid { " + prefix + 'mark("validated");',
        )
    artifacts = sp.check_output(
        [
            "cargo",
            "test",
            "--locked",
            "--offline",
            "-p",
            "loppi-core",
            "--no-run",
            "--message-format=json-render-diagnostics",
            "--target-dir",
            str(project / "build" / ("target-" + arm.lower())),
        ],
        cwd=root,
        text=True,
    )
    exe = next(
        o["executable"]
        for o in map(json.loads, artifacts.splitlines())
        if o.get("executable") and o["target"]["name"] == "loppi-core"
    )
    assert not (out / f"core-{arm}").exists()
    shutil.copy2(exe, out / f"core-{arm}")
    print(arm, exe, flush=True)


for arm in sys.argv[2:]:
    with tempfile.TemporaryDirectory(dir=out) as root:
        build(arm, Path(root))
