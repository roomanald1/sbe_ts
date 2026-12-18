"""Bounded, read-only Linux profiling of an existing Docker process."""
import datetime as dt
import json
import pathlib
import re
import shutil
import subprocess
import time

def command(args, timeout=10):
    try:
        p = subprocess.run(args, capture_output=True, text=True,
                           timeout=timeout, check=False)
        return {"rc": p.returncode, "stdout": p.stdout[-16000:],
                "stderr": p.stderr[-4000:]}
    except (OSError, subprocess.TimeoutExpired) as e:
        return {"rc": -1, "error": str(e)}

def fields(text):
    result = {}
    for line in text.splitlines():
        m = re.match(r"^([\w()]+):?\s+(\d+)(?:\s+kB)?$", line)
        if m:
            result[m.group(1)] = int(m.group(2))
    return result

def read(path):
    try:
        return pathlib.Path(path).read_text()
    except (OSError, PermissionError):
        return None

def snapshot(pid):
    base = pathlib.Path("/proc") / str(pid)
    cgroup = read(base / "cgroup") or ""
    match = re.search(r"^0::(.*)$", cgroup, re.M)
    cg = pathlib.Path("/sys/fs/cgroup") / match.group(1).lstrip("/") if match else None

    data = {
        "timestamp": dt.datetime.now(dt.timezone.utc).isoformat(),
        "pid": pid,
        "status": fields(read(base / "status") or ""),
        "smaps_rollup": fields(read(base / "smaps_rollup") or ""),
        "process_io": fields(read(base / "io") or ""),
        "cgroup": {},
    }
    if cg:
        for name in ("memory.current", "memory.max", "memory.peak",
                     "memory.swap.current", "memory.swap.peak"):
            value = read(cg / name)
            if value and value.strip().isdigit():
                data["cgroup"][name] = int(value.strip())
        for name in ("memory.stat", "memory.events",
                     "memory.pressure", "io.stat"):
            value = read(cg / name)
            if value is not None:
                data["cgroup"][name] = value[:12000]
    return data

def delta(before, after, section):
    a, b = before.get(section, {}), after.get(section, {})
    return {k: b[k] - a[k] for k in a.keys() & b.keys()
            if isinstance(a[k], int) and isinstance(b[k], int)
            and b[k] >= a[k]}

def identity(name):
    result = command(["docker", "inspect", "--format",
        "{{.Id}}|{{.State.Running}}|{{.State.Pid}}|{{.State.StartedAt}}|{{.State.ExitCode}}|{{.State.OOMKilled}}",
        name])
    if result["rc"] != 0:
        return {"error": result}
    parts = result["stdout"].strip().split("|")
    if len(parts) != 6:
        return {"error": "Unexpected Docker inspect response"}
    return dict(zip(("id", "running", "pid", "started",
                     "exit_code", "oom_killed"), parts))


def profiler_capabilities():
    result = {}
    for tool in ("perf", "heaptrack", "gdb", "addr2line", "readelf"):
        path = shutil.which(tool)
        if not path:
            result[tool] = {"status": "UNAVAILABLE", "reason": "not installed"}
            continue

        if tool == "perf":
            probe = command([path, "--version"], 5)
            ok = probe["rc"] == 0
            result[tool] = {
                "status": "AVAILABLE" if ok else "UNAVAILABLE",
                "path": path,
                "reason": "" if ok else (
                    probe.get("stderr", "") +
                    probe.get("stdout", "") +
                    probe.get("error", "")
                )[-1500:]
            }
        elif tool == "heaptrack":
            result[tool] = {
                "status": "INSTALLED_ATTACH_DISABLED",
                "path": path,
                "reason": "Live injection may crash the target process"
            }
        else:
            result[tool] = {"status": "INSTALLED", "path": path}
    return result


def oom_evidence(container_id):
    probe = command(["dmesg", "--ctime"], 8)
    if probe["rc"] != 0:
        return {
            "status": "UNAVAILABLE",
            "reason": probe.get("stderr", probe.get("error", ""))[-500:]
        }

    lines = probe["stdout"].splitlines()
    matches = [
        line for line in lines
        if re.search(
            r"oom-kill|out of memory|killed process|memory cgroup",
            line, re.I
        )
    ]
    exact = [
        line for line in matches
        if container_id and container_id in line
    ]
    return {
        "status": "OBSERVED" if matches else "NO_MATCH",
        "container_id_matched": bool(exact),
        "matching_lines": exact[-20:],
        "recent_oom_lines": matches[-30:],
        "limitation": (
            "Kernel events may refer to older container instances; "
            "do not attribute an event without matching identity."
        )
    }

def collect(name, seconds, out):
    out = pathlib.Path(out)
    out.mkdir(parents=True, exist_ok=True)
    result = {
        "container": name,
        "duration_requested": seconds,
        "tools": profiler_capabilities(),
        "heap_attribution": {
            "status": "UNAVAILABLE",
            "reason": "No verified allocator-native or safe live allocation-stack capture configured."
        },
    }

    start = identity(name)
    result["identity_before"] = start
    result["oom_evidence"] = oom_evidence(start.get("id"))
    result["exit_137"] = start.get("exit_code") == "137"

    if start.get("running") != "true" or int(start.get("pid", 0)) <= 0:
        result["status"] = "NOT_RUNNING"
        result["reason"] = "Container is stopped; live profiling not attempted."
        return result

    pid = int(start["pid"])
    before = snapshot(pid)
    result["before"] = before

    try:
        exe = pathlib.Path(f"/proc/{pid}/exe").resolve(strict=True)
        result["executable"] = str(exe)
        result["build_id"] = command(
            ["readelf", "-n", f"/proc/{pid}/exe"], 10
        ) if shutil.which("readelf") else {"status": "UNAVAILABLE"}
    except (OSError, PermissionError) as e:
        result["executable_error"] = str(e)

    cg = before.get("cgroup", {})
    current = cg.get("memory.current")
    limit = cg.get("memory.max")
    pressure = current / limit if current is not None and limit else None
    result["memory_limit_fraction"] = pressure

    perf_info = result["tools"]["perf"]
    perf = perf_info.get("path") if perf_info["status"] == "AVAILABLE" else None
    paranoid = read("/proc/sys/kernel/perf_event_paranoid")
    result["perf_event_paranoid"] = paranoid.strip() if paranoid else None

    if not perf:
        result["perf_status"] = "UNAVAILABLE"
        result["perf_reason"] = perf_info.get("reason", "perf unavailable")
        time.sleep(seconds)
    elif pressure is None or pressure >= 0.90:
        result["perf_status"] = "SKIPPED"
        result["perf_reason"] = "Memory pressure >=90% or cannot be measured"
        time.sleep(seconds)
    else:
        raw = out / "perf.data"
        args = [
            perf, "record", "-q",
            "-F", "19",
            "--call-graph", "fp",
            "-p", str(pid),
            "-o", str(raw),
            "--", "sleep", str(seconds)
        ]
        attempt = command(args, seconds + 20)
        result["perf_record"] = attempt
        if attempt["rc"] == 0 and raw.exists():
            report = command([
                perf, "report", "--stdio", "--no-children",
                "-i", str(raw), "--sort", "comm,dso,symbol"
            ], 30)
            (out / "perf-report.txt").write_text(report.get("stdout", "")
                + "\n" + report.get("stderr", ""))
            result["perf_status"] = (
                "CAPTURED" if report["rc"] == 0 else "REPORT_FAILED"
            )
            result["perf_report"] = {
                "rc": report["rc"],
                "error": report.get("error", report.get("stderr", "")[-1000:])
            }
        else:
            result["perf_status"] = "UNAVAILABLE"
            result["perf_reason"] = attempt.get("error",
                                               attempt.get("stderr", "")[-1000:])

    after = snapshot(pid)
    end = identity(name)
    result["after"] = after
    result["identity_after"] = end

    stable = (start.get("id") == end.get("id")
              and start.get("started") == end.get("started")
              and end.get("running") == "true"
              and start.get("pid") == end.get("pid"))

    result["identity_stable"] = stable
    if stable:
        result["process_io_delta"] = delta(before, after, "process_io")
        result["smaps_delta"] = delta(before, after, "smaps_rollup")
        result["cgroup_memory_delta"] = {
            k: after["cgroup"][k] - v
            for k, v in before["cgroup"].items()
            if isinstance(v, int) and isinstance(after["cgroup"].get(k), int)
        }
        result["status"] = "OBSERVED"
    else:
        result["status"] = "IDENTITY_CHANGED"
        result["reason"] = "Process stopped or changed during sampling; deltas invalid"

    return result
