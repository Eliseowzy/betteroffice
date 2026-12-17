"""Compare Word fixtures with layout_chars. Build the example and run fonts.py first."""

import argparse
import json
import os
import subprocess
import tempfile
import zipfile
from xml.dom import minidom
from xml.etree import ElementTree
from collections import Counter, defaultdict
from pathlib import Path

TAB_CASES = {"tabTargetPt", "tabWrap"}
KINDS = TAB_CASES | {"nestedFloatGeom", "hfRowFloatPt",
         "autofitCols", "nestedCols", "tableCols", "floatTableGeom", "pages", "parityPages", "pageStartBlocks", "blockPage", "blockTopDeltaPt", "linePt",
         "tableHeightPt", "rowPt", "blockHeightPt", "paraGapPt", "textTopDeltaPt",
         "pageTextTopPt", "pageTextTopDeltaPt", "blockText", "gridLineBox",
         "headerTextTopPt", "headerInkInClip", "anchorPt", "pictureBoxPt", "mathLinePt", "nestedTableTopPt"}
TOLERANCE = {"nestedFloatGeom": 1, "hfRowFloatPt": 1,
             "floatTableGeom": 0.3, "headerTextTopPt": 0.6, "pictureBoxPt": 0.6, "mathLinePt": 0.6,
             "nestedTableTopPt": 0.6, "pageTextTopPt": 0.6, "pageTextTopDeltaPt": 0.6, "textTopDeltaPt": 0.2,
             "blockTopDeltaPt": 0.2, "blockHeightPt": 0.2, "tableHeightPt": 2}
ENGINE = Path(__file__).resolve().parents[2] / "target/debug/examples/layout_chars"


def body_blocks(layout, source):
    # A drawing has its own layout entry, while a hidden paragraph or bookmark
    # may have none. Fixture indices refer to the original body children.
    with zipfile.ZipFile(source) as archive:
        body = ElementTree.fromstring(archive.read("word/document.xml")).find("{*}body")
    paragraphs = [i for i, child in enumerate(body) if child.tag.endswith("}p")]
    tables = iter(i for i, child in enumerate(body) if child.tag.endswith("}tbl"))
    blocks = {}
    for entry in layout["measured"]:
        block = entry["block"]
        if block["kind"] == "paragraph" and block["id"].startswith("body:p"):
            ordinal = block["id"][6:].split(":")[0]
            if ordinal.isdecimal() and int(ordinal) < len(paragraphs):
                blocks.setdefault(paragraphs[int(ordinal)], entry)
        elif block["kind"] == "table":
            index = next(tables, None)
            if index is not None:
                blocks[index] = entry
    return blocks


def nominal_pitch(entry):
    lines = entry["measure"].get("lines", [])
    runs = entry["block"].get("runs", [])
    if len(runs) == 1 and runs[0].get("rtl") and "text" in runs[0]:
        # The nominal cs pitch excludes lines that also measure Latin digits.
        text = runs[0]["text"].encode("utf-16-le")
        def has_digits(line):
            segment = text[2 * line["headChar"]:2 * line["tailChar"]]
            return any("0" <= c <= "9" for c in segment.decode("utf-16-le"))
        lines = [line for line in lines if not has_digits(line)] or lines
    heights = Counter(line["lineHeight"] for line in lines)
    return heights.most_common(1)[0][0] * 0.75 if heights else None


def row_pitch(entry, index):
    # Word PDF rules are measured centre-to-centre. The layout includes the
    # outer halves of the table's first and last borders in those row heights.
    rows = entry["block"]["rows"]
    height = entry["measure"]["rows"][index]["height"]
    if rows[index].get("heightRule") != "exact" and not entry["block"].get("cellSpacing"):
        for edge, outer in (("top", 0), ("bottom", len(rows) - 1)):
            if index == outer:
                height -= max((cell.get("borders", {}).get(edge, {}).get("width", 0)
                               for cell in rows[index]["cells"]), default=0) / 2
    return height * 0.75


def header_boxes(layout, page):
    header = page.get("header", {})
    variants = layout.get("headersFooters", {}).get("variants", [])
    variant = next((v for v in variants if v["rId"] == header.get("rId")), None)
    if not variant:
        return
    blocks = {m["block"]["id"]: m for m in variant["measured"]}
    for item in header["primitives"]:
        if item["kind"] != "text" or not item["text"].strip():
            continue
        entry = blocks.get(item.get("blockKey"))
        if not entry:
            continue
        line = entry["measure"]["lines"][item["lineIndex"]]
        spacing = entry["block"].get("attrs", {}).get("spacing", {})
        scale = spacing.get("line", 1) if spacing.get("lineRule") == "auto" else 1
        scale = scale if 0 < scale < 1 else 1
        yield (item["baselineY"] - line["ascent"] / scale,
               item["baselineY"] + line["descent"] / scale)


def painted_table_bounds(primitives, table_id, x=0, y=0):
    rules = [item for item in primitives if item["kind"] == "line"
             and item.get("cell", {}).get("cellId", "").startswith(table_id + "-r")]
    if not rules:
        return None
    xs = [line[k] for line in rules for k in ("x1", "x2")]
    top = min(min(line["y1"], line["y2"]) for line in rules)
    return {"left": (min(xs) - x) * 0.75, "right": (max(xs) - x) * 0.75, "top": (top - y) * 0.75}


def cell_objects(table, primitives):
    rules = {}
    for item in primitives:
        if item["kind"] == "line" and item["y1"] == item["y2"] and "cell" in item:
            key = item["cell"]["cellId"]
            rules.setdefault(key, []).append(item["y1"])
    previous = None
    for i, row in enumerate(table["rows"]):
        for j, cell in enumerate(row["cells"]):
            key = f"{table['id']}-r{i}-c{j}"
            edges = rules.get(key, [])
            top = min(edges) if len(edges) > 1 else previous
            for block in cell["blocks"]:
                if block["kind"] == "table":
                    inner = rules.get(block["id"] + "-r0-c0")
                    if inner and top is not None:
                        yield "nestedTableTopPt", (min(inner) - top - cell.get("padding", {}).get("top", 0)) * 0.75
                for run in block.get("runs", []):
                    if "inlineMath" in run:
                        # The PDF probe measures the union of Cambria Math span boxes,
                        # independent of paragraph leading and the equation's ink bounds.
                        glyphs = [item for item in run["inlineMath"]["items"] if item["kind"] == "glyph"]
                        if glyphs:
                            top = min(g["y"] - 0.95 * g["size"] for g in glyphs)
                            bottom = max(g["y"] + 0.222 * g["size"] for g in glyphs)
                            yield "mathLinePt", (bottom - top) * 0.75
            previous = max(edges) if edges else None


def observations(layout, display, cases, source):
    blocks = body_blocks(layout, source)
    indices = {m["block"]["id"]: i for i, m in blocks.items()}
    pages = layout["layout"]["pages"]
    starts, first, baselines, tops = [], {}, {}, {}
    for number, page in enumerate(pages, 1):
        body = [f for f in page["fragments"] if f["blockId"] in indices]
        starts.append(indices[body[0]["blockId"]] if body else None)
        for fragment in body:
            first.setdefault(indices[fragment["blockId"]], (number, fragment))
        for fragment in body:
            if fragment["kind"] == "table" and not fragment.get("isFloating"):
                tops.setdefault(number, fragment["y"] * 0.75)
                break
            if fragment["kind"] == "paragraph":
                break
        for item in display["pages"][number - 1]["primitives"]:
            if item["kind"] != "text" or not item["text"].strip():
                continue
            index = indices.get(item.get("blockKey"))
            if index is None:
                continue
            baselines.setdefault(index, (number, item["baselineY"]))
            bounds = first.get(index)
            if bounds and bounds[0] == number:
                tops.setdefault(number, bounds[1]["y"] * 0.75)
    for ordinal, case in enumerate(cases):
        kind = case["kind"]
        if kind in TAB_CASES:
            entry = blocks[ordinal]
            lines = entry["measure"]["lines"]
            if kind == "tabWrap":
                yield len(lines) > 1
            else:
                start = entry["block"]["attrs"]["indent"]["firstLine"]
                advance = sum(s["advance"] for s in lines[0]["bidiSlices"] if s["runIndex"] == 0)
                yield (start + advance) * 0.75
        elif kind in ("pages", "parityPages"):
            yield len(pages)
        elif kind == "pageStartBlocks":
            yield starts
        elif kind == "blockPage":
            location = first.get(case["block"])
            yield location[0] if location else None
        elif kind in ("blockTopDeltaPt", "paraGapPt", "textTopDeltaPt"):
            locations = baselines if kind == "textTopDeltaPt" else first
            a, b = locations.get(case["from"]), locations.get(case["to"])
            if not a or not b or a[0] != b[0]:
                yield None
            elif kind == "textTopDeltaPt":
                yield (b[1] - a[1]) * 0.75
            else:
                height = a[1]["height"] if kind == "paraGapPt" else 0
                yield (b[1]["y"] - a[1]["y"] - height) * 0.75
        elif kind == "nestedFloatGeom":
            index = case["block"]
            cell = blocks[index]["block"]["rows"][case["row"]]["cells"][case["cell"]]
            table, = [b for b in cell["blocks"] if b["kind"] == "table" and b.get("floating")]
            page = display["pages"][first[index][0] - 1]
            yield painted_table_bounds(page["primitives"], table["id"])
        elif kind == "hfRowFloatPt":
            # These probes have one floating table per header. The source
            # renderer's row index counts synthetic paragraphs around it.
            headers = {p["header"]["rId"]: p for p in reversed(display["pages"]) if p.get("header")}
            rid = sorted(headers)[case["part"]]
            page = headers[rid]
            header = page["header"]
            variant = next(v for v in layout["headersFooters"]["variants"] if v["rId"] == rid)
            table, = [m["block"] for m in variant["measured"] if m["block"].get("floating")]
            yield painted_table_bounds(header["primitives"], table["id"], page["contentBounds"]["x"], header["y"])
        elif kind == "floatTableGeom":
            number, box = first[case["block"]]
            page = pages[number - 1]
            left = box["x"]
            right = left + box["width"]
            mid = (page["size"]["w"] + page["margins"]["left"] - page["margins"]["right"]) / 2
            spec = blocks[case["block"]]["block"]["floating"].get("tblpXSpec")
            side = "right" if spec == "right" or (left + right) / 2 > mid + 0.5 else "left"
            yield {"left": left * 0.75, "right": right * 0.75, "side": side}
        elif kind == "pageTextTopPt":
            yield tops.get(case["page"])
        elif kind == "pageTextTopDeltaPt":
            a, b = tops.get(case["page"]), tops.get(case["control"])
            yield a - b if a is not None and b is not None else None
        elif kind in ("headerTextTopPt", "headerInkInClip"):
            page = display["pages"][case["page"] - 1]
            boxes = list(header_boxes(layout, page))
            if not boxes:
                yield None
            elif kind == "headerTextTopPt":
                yield min(top for top, _ in boxes) * 0.75
            else:
                header = page["header"]
                yield all(header["y"] - 0.001 <= top and bottom <= header["y"] + header["height"] + 0.001
                          for top, bottom in boxes)
        elif case["block"] not in blocks:
            yield None
        elif kind in ("anchorPt", "pictureBoxPt", "mathLinePt", "nestedTableTopPt"):
            index = case["block"]
            block = blocks[index]["block"]
            page = display["pages"][first[index][0] - 1]
            if kind in ("pictureBoxPt", "anchorPt"):
                values = [{"x": item["x"] * 0.75, "y": item["y"] * 0.75, "right": (item["x"] + item["w"]) * 0.75}
                          for item in page["primitives"] if item["kind"] == "image"
                          and item.get("blockKey") == block["id"]]
            else:
                values = [value for key, value in cell_objects(block, page["primitives"]) if key == kind]
            nth = case.get("nth", 0)
            yield values[nth] if nth < len(values) else None
        elif kind == "blockText":
            runs = blocks[case["block"]]["block"].get("runs", [])
            yield "".join("\n" if r["kind"] == "lineBreak" else r.get("text", "") for r in runs)
        else:
            measured = blocks[case["block"]]["measure"]
            if kind in ("autofitCols", "nestedCols", "tableCols"):
                if kind == "nestedCols":
                    children = measured["rows"][case["row"]]["cells"][case["cell"]]["blocks"]
                    measured = next((child for child in children if child["kind"] == "table"), {})
                columns = measured.get("columnWidths", [])
                if isinstance(case["expect"], dict):
                    yield {"sum": round(sum(columns) * 15)}
                else:
                    yield [round(width * 15) for width in columns]
            elif kind in ("tableHeightPt", "blockHeightPt"):
                yield measured["totalHeight"] * 0.75
            elif kind == "rowPt":
                yield row_pitch(blocks[case["block"]], case["row"])
            elif kind in ("linePt", "gridLineBox"):
                yield nominal_pitch(blocks[case["block"]])


def tab_probe(source, target, cases):
    """Materialize the pen position and following segment, which are pure inputs."""
    def paragraph(case):
        if case.get("gridPt", 36) != 36:
            raise ValueError("expected a 36pt default tab grid")
        stops = "".join(f'<w:tab w:val="{s.get("val", "left")}" w:pos="{round(s["pos"] * 20)}"/>'
                        for s in case.get("stopsPt", []))
        pos = round(case["xPt"] * 20)
        # The probes use 11pt Arial digits of advance 6.12pt.
        text = "0" * round(case.get("segWidthPt", 0) / 6.12)
        return (f'<w:p><w:pPr><w:tabs>{stops}</w:tabs><w:ind w:firstLine="{pos}"/></w:pPr>'
                '<w:r><w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial"/><w:sz w:val="22"/></w:rPr>'
                f'<w:tab/><w:t xml:space="preserve">{text}</w:t></w:r></w:p>')
    width = round(cases[0].get("paraWPt", 500) * 20)
    content = "".join(map(paragraph, cases))
    xml = (f'<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{content}'
           f'<w:sectPr><w:pgSz w:w="{width+1440}" w:h="15840"/>'
           '<w:pgMar w:top="720" w:bottom="720" w:left="720" w:right="720"/></w:sectPr></w:body></w:document>')
    with zipfile.ZipFile(source) as archive, zipfile.ZipFile(target, "w") as out:
        for entry in archive.infolist():
            out.writestr(entry, xml if entry.filename == "word/document.xml" else archive.read(entry))
    return target


def with_font(source, target, font, blocks):
    with zipfile.ZipFile(source) as src, zipfile.ZipFile(target, "w") as out:
        for entry in src.infolist():
            data = src.read(entry)
            if entry.filename == "word/document.xml":
                doc = minidom.parseString(data)
                body = doc.getElementsByTagName("w:body")[0]
                paragraphs = [n for n in body.childNodes if n.nodeType == n.ELEMENT_NODE]
                for index in blocks:
                    paragraph = paragraphs[index]
                    for props in paragraph.getElementsByTagName("w:rPr"):
                        faces = props.getElementsByTagName("w:rFonts")
                        face = faces[0] if faces else props.appendChild(doc.createElement("w:rFonts"))
                        face.setAttribute("w:cs", font)
                data = doc.toxml(encoding="utf-8")
            out.writestr(entry, data)
    return target


def matches(actual, expected, tolerance):
    if isinstance(expected, list):
        return (isinstance(actual, list) and len(actual) == len(expected)
                and all(matches(a, b, tolerance) for a, b in zip(actual, expected)))
    if isinstance(expected, dict):
        return isinstance(actual, dict) and all(matches(actual.get(k), v, tolerance)
                                                for k, v in expected.items())
    if type(expected) in (int, float) and type(actual) in (int, float):
        return abs(actual - expected) <= tolerance
    return actual == expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("truths", type=Path)
    parser.add_argument("fonts", type=Path)
    parser.add_argument("--engine", type=Path, default=ENGINE)
    parser.add_argument("--kind", choices=sorted(KINDS), action="append")
    args = parser.parse_args()
    totals, failed = Counter(), Counter()
    skipped = 0
    with tempfile.TemporaryDirectory() as tmp:
        dump = Path(tmp) / "layout.json"
        display = Path(tmp) / "display.json"
        for path in sorted(args.truths.glob("*/truth.json")):
            fixture = json.loads(path.read_text())
            documents = defaultdict(list)
            for case in fixture["cases"]:
                if case["kind"] not in (args.kind or KINDS):
                    skipped += 1
                else:
                    name = case.get("docx", fixture.get("docx", "probe.docx"))
                    font = case.get("font") if case["kind"] == "linePt" else None
                    width = case.get("paraWPt", 500) if case["kind"] in TAB_CASES else None
                    documents[name, font, width].append(case)
            for (name, font, width), cases in documents.items():
                doc = path.parent / name
                if width is not None:
                    doc = tab_probe(doc, Path(tmp) / "tab.docx", cases)
                elif font:
                    doc = with_font(doc, Path(tmp) / "override.docx", font,
                                    {case["block"] for case in cases})
                dump.unlink(missing_ok=True)
                display.unlink(missing_ok=True)
                subprocess.run([args.engine, doc, args.fonts], check=True,
                               env=dict(os.environ, LAYOUT_CHARS_LAYOUT=str(dump),
                                        LAYOUT_CHARS_DUMP=str(display)),
                               stdout=subprocess.DEVNULL)
                values = list(observations(json.loads(dump.read_text()), json.loads(display.read_text()), cases, doc))
                if len(values) != len(cases):
                    raise ValueError(f"{doc}: expected {len(cases)} observations, got {len(values)}")
                for case, actual in zip(cases, values):
                    kind, expected = case["kind"], case["expect"]
                    totals[kind] += 1
                    if matches(actual, expected, case.get("tol", TOLERANCE.get(kind, 0))):
                        continue
                    failed[kind] += 1
                    block = f" block {case['block']}" if "block" in case else ""
                    if font:
                        block += f" ({font})"
                    print(f"{path.parent.name}/{name} {kind}{block} "
                          f"expected {expected}, got {actual}")
    if not totals:
        parser.error("no matching assertions")
    for kind, count in sorted(totals.items()):
        print(f"{kind}: {count - failed[kind]}/{count}")
    print(f"Total: {sum(totals.values()) - sum(failed.values())}/{sum(totals.values())}")
    print(f"Skipped {skipped} other assertions")
    return int(bool(failed))


if __name__ == "__main__":
    raise SystemExit(main())
