"""Create two disposable Word files. Never opens a user document."""
import sys
from pathlib import Path
from zipfile import ZipFile

from docx import Document
from docx.oxml.ns import qn
from docx.shared import Inches, Pt, RGBColor


def specification(path, title, sections):
    target = path / (title + ".docx")
    if target.exists():
        raise FileExistsError(target)
    doc = Document()
    section = doc.sections[0]
    section.page_width = Inches(8.5)
    section.page_height = Inches(11)
    section.left_margin = section.right_margin = Inches(1)
    section.top_margin = section.bottom_margin = Inches(1)
    for name, size in [("Normal", 12), ("Heading 1", 15), ("Title", 20)]:
        style = doc.styles[name]
        style.font.name = "Times New Roman"
        style.font.size = Pt(size)
        style.font.color.rgb = RGBColor(0, 0, 0)
        style.font.bold = name != "Normal"
        style._element.rPr.rFonts.set(qn("w:eastAsia"), "PingFang SC")
        style.paragraph_format.line_spacing = 1.1
        style.paragraph_format.space_after = Pt(6)
    for border in doc.styles["Title"].element.xpath("./w:pPr/w:pBdr/w:bottom"):
        border.set(qn("w:val"), "nil")
    doc.add_paragraph(title, "Title")
    for heading, paragraphs in sections:
        doc.add_heading(heading, 1)
        for text in paragraphs:
            p = doc.add_paragraph()
            for i, span in enumerate(text.split("*")):
                p.add_run(span).bold = i % 2 == 1
    doc.core_properties.author = "Doudive"
    doc.core_properties.title = title
    doc.save(target)


def long_documents(root):
    # Numbering denotes original paragraph IDs, independent of later moves.
    def paragraphs(replacements):
        return [replacements.get(n, f"第 {n} 项记录由值班人员现场核对编号、完好状态和质检签章，交接双方分别签字留档。")
                for n in range(3, 171)]

    specification(root, "远岚履约方案", [("交货与复检", paragraphs({
        108: "复检人员应按批次复核样品。每天开箱验收一次。",
        109: "试运行结束后，供货方须在 *三个工作日*内移交设备台账及 *2 份*检验报告。",
        110: "试运行结束后，收货方须在五个工作日内移交记录。",
    }))])
    specification(root, "磐石交付说明", [("包件与库存", paragraphs({
        9: "旧版项目组负责进度复核。", 23: "发生破损时附现场照片，由物流人员签字。",
        120: "暂存区按物品类别划分，易损件移交前须复核外包装。",
        134: "总额为 *128,000 元*，报价自提交之日起 90 天内有效。",
        136: "所有纸质记录在归档前须由现场负责人签字。",
        137: "旧版*项目组*负责次日同步交付情况。",
        151: "接到通知之后，我们将会在 2 小时以内尽快地对这件事作出响应，并且在三个工作日之内给出书面答复。",
        163: "回执由旧版项目组保管。", 169: "旧版项目不在本次变更范围。",
    }))])


def exact(root, verify):
    inputs = {
        "江湾交接记录": ["江湾现场记录", "保留  A&B 及编号 0027。", "交付时间为 8 个工作日。", "", "确认后归档。"],
        "明川施工方案": None,
    }
    for title, result in inputs.items():
        name = root / (title + ".docx")
        if not verify:
            specification(root, title, [("现场说明", ["旧版 *A* 仍保留历史编号。", "原本的内容", "引用旧版 A，注意旧版 B 另行处理。"])])
            sample = Document(name)
            sample.paragraphs[2].insert_paragraph_before()
            sample.save(name)
            continue
        copies = list(root.glob(title + "（修订稿*）.docx"))
        if not copies:
            raise ValueError("No revision for " + title)
        original = Document(name)
        expected = result or [p.text.replace("旧版 A", "试行 B-02") for p in original.paragraphs]
        for copy in copies:
            revised = Document(copy)
            if [p.text for p in revised.paragraphs] != expected or copy.stat().st_mode & 0o077:
                raise ValueError("Literal revision changed text or permissions")
            with ZipFile(name) as src, ZipFile(copy) as dst:
                if sorted(src.namelist()) != sorted(dst.namelist()) or [n for n in src.namelist() if src.read(n) != dst.read(n)] != ["word/document.xml"]:
                    raise ValueError("Unexpected change outside body")
            print(f"PASS {copy.name} · verified all text and ZIP members")


def verify(root, *, long=False, voice=False):
    """Check every revision in an isolated fixture folder via an independent reader."""
    source, destination = (("远岚履约方案", "磐石交付说明") if long
                           else ("云杉标书甲", "服务响应方案" if voice else "云杉标书乙"))
    original = root / (destination + ".docx")
    a = Document(root / (source + ".docx"))
    b = Document(original)
    copies = sorted(root.glob(destination + "（修订稿*.docx"))
    if not copies:
        raise FileNotFoundError("No revision found")
    for copy in copies:
        def verify_condition(value, what):
            if not value:
                raise ValueError(f"{copy.name} failed check: {what}")

        updated = Document(copy)
        verify_condition(copy.stat().st_mode & 0o077 == 0, "private file permissions")
        with ZipFile(original) as before, ZipFile(copy) as after:
            verify_condition(sorted(before.namelist()) == sorted(after.namelist()), "ZIP members")
            changed = [n for n in before.namelist() if before.read(n) != after.read(n)]
            verify_condition(changed == ["word/document.xml"], "no unrelated parts changed")
        expected = [p.text for p in b.paragraphs]
        actual = [p.text for p in updated.paragraphs]
        if long:
            verify_condition(len(expected) == len(a.paragraphs) == 170, "input length")
            expected = [p.replace("旧版项目组", "仓配小组") for p in expected]
            expected.insert(22, expected.pop(119))
            expected.insert(136, a.paragraphs[108].text)
            verify_condition(sum(p.count("仓配小组") for p in actual) == 3, "all replacements")
            rewrite, src, dst = 151, 108, 136
            terms = ["通知", "响应", "2 小时", "三个工作日", "书面", "答复"]
        else:
            verify_condition(len(expected) == 12, "input length")
            if not voice:
                expected = [p.replace("云杉服务组", "海风项目组") for p in expected]
                expected[8] = a.paragraphs[7].text
            rewrite, src, dst = 9, 7, 8
            terms = ["云杉服务组" if voice else "海风项目组", "通知"]
            verify_condition(any(t in actual[rewrite] for t in ["回复", "答复", "响应"]), "commitment")
        verify_condition(len(expected) == len(actual), "paragraph count")
        verify_condition([i for i, (x,y) in enumerate(zip(expected, actual)) if x != y] == [rewrite],
                         "all unrelated paragraphs, moves and substitutions")
        verify_condition(len(actual[rewrite]) < len(expected[rewrite])
                         and all(t in actual[rewrite] for t in terms), "rewrite semantics and quantities")
        if not voice:
            def runs(paragraph):
                return [(r.text, r.bold, r.italic, r.underline) for r in paragraph.runs]
            verify_condition(runs(a.paragraphs[src]) == runs(updated.paragraphs[dst]), "formatting of copy")
        print(f"PASS {copy.name} · {len(actual)} paragraphs · checked all ZIP members")


if __name__ == "__main__":
    root = Path(sys.argv[1])
    if "--exact" in sys.argv[2:]:
        if "--verify" not in sys.argv[2:]:
            root.mkdir(exist_ok=True, parents=True)
        exact(root, "--verify" in sys.argv[2:])
        sys.exit(0)
    if "--verify" in sys.argv[2:]:
        verify(root, long="--long" in sys.argv[2:], voice="--voice" in sys.argv[2:])
        sys.exit(0)
    root.mkdir(exist_ok=True, parents=True)
    if "--long" in sys.argv[2:]:
        long_documents(root)
        sys.exit(0)
    specification(root, "云杉标书甲", [
        ("实施范围", ["云杉服务组负责安装设备并对接现有系统。"]),
        ("验收标准", ["双方在试运行结束后核对清单，逐项签字确认。", "项目负责人应在验收后 3 个工作日内归档记录。"]),
        ("质保承诺", ["终验合格后，设备享有 *24 个月*免费质保。", "服务组在收到故障通知后 2 小时内响应。"]),
    ])
    if "--voice" in sys.argv[2:]:
        title="服务响应方案"
    else:
        title="云杉标书乙"
    specification(root, title, [
        ("工作计划", ["云杉服务组将按合同约定完成部署。", "云杉服务组每周五提交进度报告。"]),
        ("项目验收", ["双方另行确认验收办法。", "项目负责人保留签字原件。"]),
        ("售后支持", ["质保期由双方商议。", "云杉服务组收到通知以后会尽快地给出回复。"]),
        ("预算", ["含税总价为 *128,000 元*，报价有效期为 90 天。"]),
    ])
