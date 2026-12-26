"""Observe one approved DeskNote PID at a time. No launch, control or clipboard access."""
import argparse
import ctypes
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import sys
import time

from build import APP, BASE, BIN, ROLES, check, host, output, sha256

SCENES = ("blank", "background")
CONDITIONS = Path(__file__).with_name("conditions.json")


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def parse_footprint(text):
    # Only the current total, never peak, per-region rows, RSS or a missing unit.
    lines = re.findall(r"^[ \t]*(?:Physical[ \t]+)?Footprint:[ \t]*"
                       r"(\d+(?:\.\d+)?)[ \t]*(bytes|[KMGT]i?B?|B)\b"
                       r"(?:[ \t]+\([^\n]*\))?[ \t]*$", text, re.I | re.M)
    check(len(lines) == 1, "无法唯一识别当前 physical footprint，保留原始记录并核对工具格式")
    number, unit = lines[0]
    size = round(float(number) * 1024 ** "BKMGT".index(unit.upper()[0]))
    check(size > 0, "physical footprint 必须大于零")
    return size


def identity(pid, executable):
    check(0 < pid < 2**31, "PID 无效")
    path = ctypes.create_string_buffer(4096)
    check(ctypes.CDLL("/usr/lib/libproc.dylib").proc_pidpath(pid, path, len(path)) > 0,
          "无法核对进程路径")
    check(Path(os.fsdecode(path.value)).resolve() == executable, "目标进程不是指定的隔离应用")
    uid, started = output("ps", "-p", str(pid), "-o", "uid=", "-o", "lstart=",
                          env=dict(os.environ, LC_ALL="C")).split(maxsplit=1)
    check(int(uid) == os.getuid(), "目标必须属于当前测试账户")
    return [pid, started]


def collect(record, executable):
    pid = record["process"][0]

    def same_process():
        check(identity(pid, executable) == record["process"], "采样期间进程发生更换")

    print("从场景就绪起空闲 30 秒，再每隔 5 秒读取一次，共 3 次。请勿操作应用。", flush=True)
    start = time.monotonic()
    for n in range(3):
        target = 30 + n * 5
        time.sleep(max(0, start + target - time.monotonic()))
        same_process()
        elapsed = time.monotonic() - start
        check(abs(elapsed - target) < 1, "采样间隔异常，可能发生了休眠或超时")
        result = subprocess.run(["/usr/bin/footprint", "-p", str(pid)], text=True,
                                capture_output=True, env=dict(os.environ, LC_ALL="C"), timeout=10)
        same_process()
        # Do not retain process paths, mappings or any other memory report details.
        raw = [line.strip() for line in (result.stdout + "\n" + result.stderr).splitlines()
               if re.match(r"^\s*(?:Physical\s+)?Footprint\b", line, re.I)]
        record["samples"].append(dict(elapsed=elapsed, raw=raw, exit=result.returncode))
        check(result.returncode == 0, f"footprint 退出码 {result.returncode}，请核对采样权限")
        parse_footprint("\n".join(raw))


def sample(root, role, scene, pid):
    info = read(root / role / "build.json")
    check(info["role"] == role and info["host"] == host(), "构建与采样环境不一致")
    exe = root / role / BIN
    check(exe.resolve() == exe and sha256(exe) == info["files"][str(BIN.relative_to(APP))],
          "可执行文件路径或哈希不匹配")
    conditions = read(root / "conditions.json")
    check(conditions.keys() == read(CONDITIONS).keys() and
          all(isinstance(x, str) and x.strip() for x in conditions.values()), "请填写全部测试条件")
    process = identity(pid, exe)
    runs = root / "runs"
    runs.mkdir(exist_ok=True)
    for path in runs.glob("*.json"):
        check(read(path)["process"] != process, "每轮必须完全退出并重新启动")
    print(scene, role, process, conditions)
    check(input("确认隔离测试机、780×645 空白窗或已关窗后台、服务齐全且初始化完成 [yes] ") == "yes",
          "本轮尚未开始")
    now = datetime.now(timezone.utc)
    record = dict(time=now.isoformat(), role=role, scene=scene, conditions=conditions,
                  process=process, build=sha256(root / role / "build.json"), samples=[],
                  invalid="未完成")
    path = runs / now.strftime("%Y%m%dT%H%M%S.%fZ.json")
    try:
        collect(record, exe)
        check(input("确认全程无异步任务或干扰，菜单栏、快捷键、剪贴栏、自动添加和唤回可用 [yes] ") == "yes",
              "场景或功能复核未通过")
        check(identity(pid, exe) == process, "唤回后进程变化")
        record["invalid"] = None
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        record["invalid"] = str(error)
        raise
    finally:
        with path.open("x", encoding="utf-8") as f:
            json.dump(record, f, ensure_ascii=False, indent=2)
        print(path)


def stats(rounds):
    return dict(rounds=rounds, minimum=min(rounds), maximum=max(rounds), median=median(rounds))


def compare(records, manifests):
    result = {"unit": "bytes", "invalid": []}
    valid = []
    seen = set()
    for record in records:
        if record["invalid"] is not None:
            result["invalid"].append([record["time"], record["invalid"]])
            continue
        check(tuple(record["process"]) not in seen, "不可重复使用同一次启动")
        seen.add(tuple(record["process"]))
        check(not valid or record["conditions"] == valid[0]["conditions"], "测试条件不一致")
        check(record["build"] == manifests[record["role"]], "构建记录发生变化")
        check(record["scene"] in SCENES and len(record["samples"]) == 3, "场景或样本数量错误")
        for i, item in enumerate(record["samples"]):
            check(item["exit"] == 0 and abs(item["elapsed"] - (30 + 5 * i)) < 1, "采样失败或间隔异常")
        valid.append(record)
    for scene in SCENES:
        summary = result[scene] = {}
        for role in ROLES:
            rounds = [median(parse_footprint("\n".join(s["raw"])) for s in r["samples"])
                      for r in valid if r["role"] == role and r["scene"] == scene]
            check(len(rounds) <= 5, "超过五个有效轮次，请使用独立批次，避免挑选结果")
            if rounds:
                summary[role] = stats(rounds)
        if not all(len(summary.get(role, {}).get("rounds", [])) == 5 for role in ROLES):
            summary["status"] = "缺少五轮有效读数，暂不计算降幅"
            continue
        old, new = (summary[role]["median"] for role in ROLES)
        spread = max(summary[role]["maximum"] - summary[role]["minimum"] for role in ROLES)
        summary["reduction_percent"] = (old - new) * 100 / old
        summary["max_spread"] = spread
        if 0 < old - new <= spread:
            summary["status"] = "降幅未超过轮间波动，未证实"
        else:
            summary["status"] = "达到 30%" if new * 10 <= old * 7 else "未达到 30%"
    return result


def report(root):
    manifests, environment = {}, None
    for role in ROLES:
        path = root / role / "build.json"
        if path.exists():
            info = read(path)
            check(info["role"] == role and (role != "old" or info["commit"] == BASE), "版本身份不匹配")
            current = {k: info[k] for k in ("host", "sdk", "signing", "profile", "rustc", "cargo")}
            check(environment in (None, current), "两版构建条件不同")
            environment, manifests[role] = current, sha256(path)
    data = compare([read(p) for p in sorted((root / "runs").glob("*.json"))], manifests)
    print(json.dumps(data, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    one = commands.add_parser("sample")
    one.add_argument("root", type=Path)
    one.add_argument("role", choices=ROLES)
    one.add_argument("scene", choices=SCENES)
    one.add_argument("pid", type=int)
    commands.add_parser("report").add_argument("root", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    try:
        if args.action == "sample":
            sample(args.root.resolve(), args.role, args.scene, args.pid)
        else:
            report(args.root.resolve())
    except (ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
