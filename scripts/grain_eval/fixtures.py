"""Freeze a balanced Flash migration panel. All private sources stay outside Git."""

import hashlib
import json
import os
import sys
import uuid
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont
from PIL.ImageFilter import GaussianBlur

os.umask(0o077)
source = Path(sys.argv[1]).resolve()
out = Path(sys.argv[2]).resolve()
out.mkdir(parents=True, exist_ok=False)


def digest(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


def write(name, **case):
    (out / (name + ".json")).write_text(
        json.dumps(case, sort_keys=True, ensure_ascii=False)
    )


def uid(n):
    return str(uuid.UUID(int=n))


def prior(title="项目例会", a=1000, z=6000, mask=1, number=90, **extra):
    return dict(
        id=uid(number), title=title, start_ms=a, end_ms=z, source_mask=mask, **extra
    )


def row(txt, a=1000, z=6000, channel="microphone"):
    return [a, z, channel, txt]


for idx in range(1, 13):
    key = f"c{idx:02}"
    root = source / "cases/coarse" / key
    m = json.loads((root / "manifest.json").read_text())
    assert digest(root / "coarse-input.json") == m["source_sha256"]
    windows = m["frozen_windows"]
    before = []
    if len(windows) > 1:
        before = json.loads(
            (
                source / f"runs/coarse-r1/{key}/window-{len(windows) - 1:02}-saved.json"
            ).read_text()
        )["events"]
    common = {
        "kind": "candidate",
        "fixture": str(source / "fixtures/coarse.sqlite"),
        "from_ms": m["from_ms"],
        "to_ms": m["to_ms"],
        "required": m["required_facts"],
        "forbidden": m["forbidden_errors"],
        "summary_rule": m["summary_rule"],
    }
    write(key, prior=before, windows=windows[-1:], **common)
    write("chain" + key, windows=windows, **common)

projects = [
    "松涛",
    "青鸟",
    "海星",
    "银杏",
    "落霞",
    "金桂",
    "石榴",
    "红杉",
    "云杉",
    "丹枫",
    "明月",
    "苍穹",
    "金星",
    "星辰",
    "青山",
    "彩云",
    "青松",
    "远洋",
    "陶瓷",
    "江南",
    "雄鹰",
    "紫竹",
    "竹林",
    "山川",
]
people = [
    "林晓",
    "陈静",
    "王蕾",
    "李清",
    "周文",
    "丁宁",
    "韩雪",
    "吴杰",
    "赵平",
    "孙宇",
    "朱云",
    "卢伟",
    "何佳",
    "沈立",
    "方华",
    "叶秋",
    "高峰",
    "许静",
    "刘海",
    "郑文",
    "冯明",
    "马强",
    "黄悦",
    "罗洋",
]
for i in range(24):
    name, who = projects[i], people[i]
    n = str(240 + 13 * i)
    day = "周" + "一二三四五六"[i % 6]
    facts = [name, who, n, day]
    assignment = (
        f"{name}项目的样品交付由{who}负责，定在{day}交付{n}件样品，目前还没发货。"
    )
    if i < 12:
        extra = {}
        if i < 3:
            rows = [row(["嗯。", "呃，啊。", "嗯嗯，哦。"][i])]
            expect = []
        elif i < 6:
            rows = [
                row(assignment + "会议到此结束。", 1000, 3000),
                row(
                    "现在是完全无关的法语课。今天学习法语数字的读音，请跟读。",
                    4000,
                    6000,
                ),
            ]
            expect = facts + ["法语"]
        elif i < 9:
            rows = [row("继续刚才的项目会。上次写的100件不对，正式更正。" + assignment)]
            extra = {
                "prior": [
                    prior(
                        name + "项目例会",
                        100,
                        990,
                        summary=f"{name}项目预计交付100件。",
                    )
                ]
            }
            expect = facts
        else:
            rows = [
                row(assignment),
                row("这是已确认的活动，保留。", 6000, 8500, "system"),
            ]
            extra = {
                "tags": True,
                "prior": [prior("已确认", 6000, 8500, 2, complete=True)],
            }
            expect = facts
        write(
            f"c{i + 13:02}",
            kind="candidate",
            rows=rows,
            required=expect,
            windows=[
                {
                    "id": uid(270 + i),
                    "start_ms": 1000,
                    "end_ms": 8500 if i >= 9 else 6000,
                }
            ],
            **extra,
        )
    title = "未命名事件" if i < 6 else "人工标题" + name if i < 12 else name + "讨论"
    rows = [row(assignment)]
    if i >= 18:
        rows = [
            row(
                f"讨论{name}的样品准备。"
                + ("核对包装尺寸和质检清单，确保明细准确。" * 8),
                1000,
                2000,
            ),
            row(
                "物流单据先保留，现阶段没有发货。"
                + ("仍需逐项核实批次、包装、规格与清单。" * 10),
                2000,
                3500,
            ),
            row(f"明确一下，负责人是{who}。", 3500, 4600),
            row(f"{day}要交付{n}件，仍在准备。", 4600, 6000),
        ]
    write(
        f"e{i + 1:02}",
        kind="event",
        prior=[prior(title, complete=True, locked=6 <= i < 12)],
        tags=12 <= i < 18,
        rows=rows,
        required=facts,
    )
    instruction = "将这次项目会议合并为一个完整事件"
    extra = {}
    if i < 6:
        rows = [
            row(assignment + "项目会议已结束。", 1000, 3200),
            row("这是另外一节独立的绘画课，今天练习水彩画。", 3500, 6000),
        ]
        old = [prior("两项活动")]
        instruction = "请把项目会议与水彩绘画课拆成两个独立事件"
        required = facts + ["水彩"]
    elif i < 12:
        rows = [
            row(f"今天继续讨论{name}项目。", 1000, 3000),
            row(assignment, 3000, 6000),
        ]
        old = [
            prior("例会上半段", 1000, 3000),
            prior("例会下半段", 3000, 6000, number=91),
        ]
        required = facts
    elif i < 18:
        rows = [
            row(assignment),
            row("播放古典音乐课程，与会议无关。", 1000, 6000, "system"),
        ]
        old = [prior("合并的旧记录", mask=3)]
        instruction = "单独整理麦克风中的项目交付会议"
        required = facts
    else:
        rows = [row(assignment, 1000, 5000), row("会议结束，未发货。", 5000, 6000)]
        old = [prior(name + "例会", 1000, 5000)]
        extra = {"adjust": True}
        required = facts
    write(
        f"r{i + 1:02}",
        kind="reorganization",
        title=instruction,
        rows=rows,
        prior=old,
        required=required,
        **extra,
    )
    if i < 2:
        write(
            f"x{i + 1:02}",
            kind="reorganization",
            title="如果已有一场完整的项目会议就原样保留，无需任何调整",
            prior=[prior(name + "项目会议", summary=assignment)],
            rows=[row(assignment)],
            required=facts,
        )
    fmt = [
        "用一句话总结",
        "输出 Markdown 待办列表",
        "只输出 Markdown 表格，列为项目、负责人、日期、数量、状态",
        "用两个小节分别写背景和结论",
        "用代码围栏包住结果，保留项目名两边的引号",
        "按本稿发言人编号整理，有编号就保留编号，没编号不要猜测",
    ][i % 6]
    article = assignment.replace(name, "“" + name + "”") if i % 6 == 4 else assignment
    if i % 6 == 3:
        article = (
            "会上梳理了生产准备情况。"
            + ("先审查质检单、每件样品的标识和物流单据，逐项通过后才准备发货。" * 20)
            + article
        )
    write(
        f"w{i + 1:02}",
        kind="workflow",
        rows=[row(article)],
        auto=(i // 6) % 2 == 0,
        precise=i >= 12,
        prior=[prior()],
        required=facts,
        prompt=fmt
        + "。务必保留项目名、负责人、交付日期、数量和当前是否已发货，不得编造。",
    )
    img = Image.new("RGB", (960, 440), (246, 248, 250))
    draw = ImageDraw.Draw(img)
    font = ImageFont.truetype("/System/Library/Fonts/STHeiti Medium.ttc", 32)
    blocks = []

    def put(x, y, txt, blocks=blocks, draw=draw, font=font):
        blocks.append(txt)
        draw.text((x, y), txt, font=font, fill=(27, 36, 52))

    if i < 6:
        for j, t in enumerate(
            [
                name + " 项目交付通知",
                f"Owner: {who}",
                f"数量：{n} 件",
                f"{day}交付，当前尚未发货。",
                "Status: Pending",
                "请核对批次与验收单，保留完整物流记录。",
            ]
        ):
            put(40, 36 + 58 * j, t)
    elif i < 9:
        for j, line in enumerate([["项目", "负责人", "数量", "日期"], facts]):
            for k, t in enumerate(line):
                draw.rectangle(
                    (40 + k * 220, 60 + j * 75, 260 + k * 220, 135 + j * 75),
                    outline=(84, 102, 128),
                )
                put(55 + k * 220, 72 + j * 75, t)
    elif i < 12:
        put(45, 42, "delivery.py")
        put(45, 116, 'project = "' + name + '"')
        put(45, 178, "count = " + n)
        put(45, 240, "print(project, count)")
    elif i < 18:
        draw.line((465, 42, 465, 360), fill="grey", width=3)
        for j, t in enumerate([name + " 项目", who + "负责", day + "交付", n + " 件"]):
            put(36, 35 + 78 * j, t)
        for j, t in enumerate(["进度", "未发货", "待核对", "验收单"]):
            put(506, 35 + 78 * j, t)
    elif i < 21:
        draw.ellipse(
            (80 + 10 * i, 55, 545 + 8 * i, 370),
            fill=["#ef8a76", "#59ae83", "#48699f"][i - 18],
        )
    else:
        put(35, 40, name + " 项目")
        put(35, 140, "交付日期：" + day)
        put(35, 240, "内部编号：")
        draw.text((235, 240), n, font=font, fill="grey")
        img.paste(img.crop((225, 205, 400, 325)).filter(GaussianBlur(16)), (225, 205))
        blocks.append("[无法辨认]")
    png = out / f"s{i + 1:02}.png"
    img.save(png)
    write(
        f"s{i + 1:02}",
        kind="screenshot",
        png=str(png),
        sha=digest(png),
        required=blocks,
    )
write("verify", kind="verification")
assert len(list(out.glob("*.json"))) == 135
print("120 main cases, 12 chains, 2 unchanged controls, 1 probe")
