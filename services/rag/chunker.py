"""Domain-agnostic, structure- and table-aware document chunking.

The chunker knows nothing about any industry. It understands generic Markdown
structure (headings, fenced code, tables) and generic unit declarations such as
``单位：万元`` / ``Unit: USD``. Every emitted chunk carries line/char offsets into
the normalized source text so the AF server can sign a verifiable evidenceId.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Iterable, Iterator, List, Optional

DEFAULT_TARGET_CHARS = 900
DEFAULT_MAX_CHARS = 1400
DEFAULT_OVERLAP_CHARS = 120
DEFAULT_MAX_TABLE_CHARS = 1800

_HEADING_RE = re.compile(r"^(#{1,6})\s+(.+?)\s*#*\s*$")
# Generic numbered section headings that are not Markdown headings, e.g.
# "第一节 概述" / "第三章 风险" / "第4节 结论".
_NUMBERED_SECTION_RE = re.compile(
    r"^\s*第[一二三四五六七八九十百零〇\d]+[节章部分篇]\s*\S.*$"
)
_UNIT_RE = re.compile(
    r"(?:[（(]\s*)?(?:单位|Unit)\s*[:：]\s*([^）)\n]{1,80})", re.IGNORECASE
)
_TABLE_SEPARATOR_RE = re.compile(r"^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?\s*$")
_FENCE_RE = re.compile(r"^\s*(```|~~~)")
_UNIT_ONLY_RE = re.compile(
    r"^\s*(?:[（(]\s*)?(?:单位|Unit)\s*[:：].*?(?:[）)])?\s*$", re.IGNORECASE
)


@dataclass
class Chunk:
    content: str
    line_start: int
    line_end: int
    char_start: int
    char_end: int
    section_path: str = ""
    unit_header: str = ""

    def as_dict(self) -> dict:
        return {
            "content": self.content,
            "lineStart": self.line_start,
            "lineEnd": self.line_end,
            "charStart": self.char_start,
            "charEnd": self.char_end,
            "sectionPath": self.section_path,
            "unitHeader": self.unit_header,
        }


@dataclass
class _Line:
    text: str
    start: int  # char offset in normalized text
    end: int  # char offset (exclusive, excluding trailing newline)
    number: int  # 1-indexed line number


def normalize_text(text: str) -> str:
    """Normalize newlines only; preserve every other character and offset."""
    return text.replace("\r\n", "\n").replace("\r", "\n")


def split_lines(text: str) -> List[_Line]:
    lines: List[_Line] = []
    offset = 0
    number = 0
    for raw in text.split("\n"):
        number += 1
        start = offset
        end = offset + len(raw)
        lines.append(_Line(raw, start, end, number))
        offset = end + 1  # account for the newline we split on
    return lines


def _is_table_line(text: str) -> bool:
    stripped = text.strip()
    return stripped.startswith("|") and stripped.count("|") >= 2


def _is_table_separator(text: str) -> bool:
    return bool(_TABLE_SEPARATOR_RE.match(text))


def _heading_level(line: _Line, in_fence: bool) -> Optional[tuple]:
    """Return (level, title) if this line opens a section."""
    if in_fence:
        return None
    match = _HEADING_RE.match(line.text)
    if match:
        return (len(match.group(1)), match.group(2).strip())
    if _NUMBERED_SECTION_RE.match(line.text):
        return (2, line.text.strip())
    return None


@dataclass
class _Block:
    """A contiguous run of source lines and the section they live in.

    ``all_lines`` is the full document line list; ``start_idx``/``end_idx`` are
    inclusive indices into it. Keeping the indices (rather than just the
    non-blank lines) lets merged prose blocks retain the blank separators, so
    ``content`` remains an exact substring of the source text.
    """

    all_lines: List[_Line]
    start_idx: int
    end_idx: int
    section_path: str
    unit: str
    is_table: bool = False

    @property
    def lines(self) -> List[_Line]:
        return self.all_lines[self.start_idx : self.end_idx + 1]

    @property
    def text(self) -> str:
        return "\n".join(line.text for line in self.lines)

    def span(self, other: "_Block") -> "_Block":
        """Return a block covering both ranges (assumes same section/unit)."""
        return _Block(
            self.all_lines,
            min(self.start_idx, other.start_idx),
            max(self.end_idx, other.end_idx),
            self.section_path,
            self.unit,
        )


def _iter_blocks(lines: List[_Line]) -> Iterator[_Block]:
    headings: List[tuple] = []  # stack of (level, title)
    current_unit = ""
    para_start: Optional[int] = None
    table_start: Optional[int] = None
    in_fence = False
    fence_marker = ""

    def section_path() -> str:
        return " / ".join(title for _, title in headings)

    def flush_paragraph(end_idx: int) -> Optional[_Block]:
        nonlocal para_start
        if para_start is None:
            return None
        block = _Block(lines, para_start, end_idx - 1, section_path(), current_unit)
        para_start = None
        return block

    def flush_table(end_idx: int) -> Optional[_Block]:
        nonlocal table_start
        if table_start is None:
            return None
        block = _Block(
            lines, table_start, end_idx - 1, section_path(), current_unit, is_table=True
        )
        table_start = None
        return block

    index = 0
    count = len(lines)
    while index < count:
        line = lines[index]
        fence = _FENCE_RE.match(line.text)
        if fence:
            marker = fence.group(1)
            if not in_fence:
                in_fence = True
                fence_marker = marker
            elif marker == fence_marker:
                in_fence = False
            if para_start is None:
                para_start = index
            index += 1
            continue

        if not in_fence:
            heading = _heading_level(line, in_fence)
            if heading is not None:
                block = flush_table(index) or flush_paragraph(index)
                if block is not None:
                    yield block
                level, title = heading
                while headings and headings[-1][0] >= level:
                    headings.pop()
                headings.append((level, title))
                current_unit = ""
                index += 1
                continue

        unit_match = _UNIT_RE.search(line.text)
        if unit_match and not in_fence:
            current_unit = unit_match.group(1).strip()

        if not in_fence and _is_table_line(line.text):
            block = flush_paragraph(index)
            if block is not None:
                yield block
            if table_start is None:
                table_start = index
            index += 1
            continue

        if table_start is not None:
            block = flush_table(index)
            if block is not None:
                yield block

        if not line.text.strip():
            block = flush_paragraph(index)
            if block is not None:
                yield block
            index += 1
            continue

        if para_start is None:
            para_start = index
        index += 1

    block = flush_table(count) or flush_paragraph(count)
    if block is not None:
        yield block


def _merge_prose(
    blocks: List[_Block], target: int, max_chars: int
) -> Iterator[_Block]:
    """Merge adjacent prose blocks in the same section up to ``target`` chars.

    Without this, annual reports (whose lines are frequently separated by blank
    lines) produce thousands of one-line chunks that dominate exact-match BM25
    ranking while carrying almost no context.
    """
    buffer: Optional[_Block] = None
    for block in blocks:
        if block.is_table:
            if buffer is not None:
                yield buffer
                buffer = None
            yield block
            continue
        if buffer is not None and (
            block.section_path != buffer.section_path or block.unit != buffer.unit
        ):
            yield buffer
            buffer = None
        if buffer is None:
            buffer = block
        elif len(buffer.text) + 1 + len(block.text) <= max_chars:
            buffer = buffer.span(block)
        else:
            yield buffer
            buffer = block
        if buffer is not None and len(buffer.text) >= target:
            yield buffer
            buffer = None
    if buffer is not None:
        yield buffer


def _slice_text_block(block: _Block, target: int, max_chars: int, overlap: int) -> Iterator[Chunk]:
    """Split a prose block into overlapping windows aligned to line boundaries."""
    if not block.lines:
        return
    total = len(block.text)
    if total <= max_chars:
        yield _chunk_from_lines(block.lines, block.section_path, block.unit)
        return

    start_idx = 0
    while start_idx < len(block.lines):
        end_idx = start_idx
        size = 0
        while end_idx < len(block.lines):
            addition = len(block.lines[end_idx].text) + (1 if end_idx > start_idx else 0)
            if size + addition > max_chars and end_idx > start_idx:
                break
            size += addition
            end_idx += 1
        if end_idx == start_idx:
            end_idx = start_idx + 1
        window = block.lines[start_idx:end_idx]
        if window:
            yield _chunk_from_lines(window, block.section_path, block.unit)
        if end_idx >= len(block.lines):
            break
        # Step back to provide overlap, but always make forward progress.
        back = end_idx
        overlap_size = 0
        while back > start_idx + 1 and overlap_size < overlap:
            back -= 1
            overlap_size += len(block.lines[back].text) + 1
        start_idx = max(back, start_idx + 1)


def _chunk_from_lines(lines: List[_Line], section: str, unit: str) -> Chunk:
    content = "\n".join(line.text for line in lines)
    return Chunk(
        content=content,
        line_start=lines[0].number,
        line_end=lines[-1].number,
        char_start=lines[0].start,
        char_end=lines[-1].end,
        section_path=section,
        unit_header=unit,
    )


def _table_header_rows(lines: List[_Line]) -> tuple:
    """Return (header_line_count, header_text). A table header is the first row
    plus an optional Markdown separator row."""
    if not lines:
        return 0, ""
    count = 1
    if len(lines) > 1 and _is_table_separator(lines[1].text):
        count = 2
    return count, "\n".join(line.text for line in lines[:count])


def _table_body_rows(lines: List[_Line]) -> List[_Line]:
    header_count, _ = _table_header_rows(lines)
    return lines[header_count:]


def _split_table_block(block: _Block, max_chars: int) -> Iterator[Chunk]:
    header_count, header_text = _table_header_rows(block.lines)
    unit = block.unit
    body = _table_body_rows(block.lines)
    if not body:
        yield _chunk_from_lines(block.lines, block.section_path, unit)
        return
    prefix_lines: List[_Line] = block.lines[:header_count]
    # A unit declaration line is reproduced so a continuation chunk keeps its
    # measurement context even after the original header is out of view.
    if unit and not _UNIT_RE.search(header_text):
        unit_line = _Line(f"（单位：{unit}）", -1, -1, -1)
        prefix_lines = prefix_lines + [unit_line]
    prefix_text = "\n".join(line.text for line in prefix_lines)
    prefix_len = len(prefix_text) + 1

    group: List[_Line] = []
    group_len = prefix_len
    for row in body:
        row_len = len(row.text) + 1
        if group and group_len + row_len > max_chars:
            yield _chunk_from_lines(prefix_lines + group, block.section_path, unit)
            group = []
            group_len = prefix_len
        group.append(row)
        group_len += row_len
    if group:
        yield _chunk_from_lines(prefix_lines + group, block.section_path, unit)


def chunk_markdown(
    text: str,
    *,
    target_chars: int = DEFAULT_TARGET_CHARS,
    max_chars: int = DEFAULT_MAX_CHARS,
    overlap_chars: int = DEFAULT_OVERLAP_CHARS,
    max_table_chars: int = DEFAULT_MAX_TABLE_CHARS,
) -> List[Chunk]:
    """Split normalized/raw Markdown text into ordered chunks."""
    text = normalize_text(text)
    lines = split_lines(text)
    blocks = list(_iter_blocks(lines))
    # A standalone unit declaration is captured as ``unit_header`` on the
    # adjacent table; emitting it as prose would duplicate it.
    prose_blocks = [
        block
        for block in blocks
        if block.is_table
        or not all(
            not line.text.strip() or _UNIT_ONLY_RE.match(line.text)
            for line in block.lines
        )
    ]
    chunks: List[Chunk] = []
    for block in _merge_prose(prose_blocks, target_chars, max_chars):
        if block.is_table:
            chunks.extend(_split_table_block(block, max_table_chars))
        else:
            chunks.extend(_slice_text_block(block, target_chars, max_chars, overlap_chars))
    # Drop chunks that carry only whitespace (e.g. trailing blank regions).
    return [chunk for chunk in chunks if chunk.content.strip()]


# ---------------------------------------------------------------------------
# Multi-format readers. Each returns normalized Markdown-ish text.
# ---------------------------------------------------------------------------


def read_markdown(path: str) -> str:
    with open(path, "r", encoding="utf-8", errors="replace") as handle:
        return normalize_text(handle.read())


def html_to_markdown(html: str) -> str:
    from bs4 import BeautifulSoup
    from markdownify import markdownify

    soup = BeautifulSoup(html, "html.parser")
    for tag in soup(["script", "style", "nav", "noscript", "footer", "aside"]):
        tag.decompose()
    root = soup.find("article") or soup.find("main") or soup.body or soup
    return normalize_text(markdownify(str(root), heading_style="ATX"))


def read_html(path: str) -> str:
    with open(path, "r", encoding="utf-8", errors="replace") as handle:
        return html_to_markdown(handle.read())


def read_pdf(path: str) -> str:
    """Extract text with a page marker before each page for traceability."""
    try:
        from pypdf import PdfReader
    except ImportError:  # pragma: no cover - optional dependency
        from PyPDF2 import PdfReader  # type: ignore

    reader = PdfReader(path)
    parts: List[str] = []
    for index, page in enumerate(reader.pages, start=1):
        parts.append(f"<!-- page {index} -->\n{(page.extract_text() or '').strip()}")
    return normalize_text("\n\n".join(parts))


def read_xlsx(path: str) -> str:
    """Render every sheet as a Markdown table under a level-2 heading."""
    from openpyxl import load_workbook

    workbook = load_workbook(path, data_only=True, read_only=True)
    parts: List[str] = []
    for sheet in workbook.worksheets:
        rows = []
        for row in sheet.iter_rows(values_only=True):
            if all(cell is None or str(cell).strip() == "" for cell in row):
                continue
            rows.append(["" if cell is None else str(cell) for cell in row])
        if not rows:
            continue
        width = max(len(row) for row in rows)
        rows = [row + [""] * (width - len(row)) for row in rows]
        header = rows[0]
        body = rows[1:]
        table_lines = ["| " + " | ".join(header) + " |", "| " + " | ".join(["---"] * width) + " |"]
        for row in body:
            table_lines.append("| " + " | ".join(cell.replace("|", "\\|") for cell in row) + " |")
        parts.append(f"## {sheet.title}\n\n" + "\n".join(table_lines))
    return normalize_text("\n\n".join(parts))


def read_document(path: str) -> str:
    lower = path.lower()
    if lower.endswith((".md", ".markdown", ".txt")):
        return read_markdown(path)
    if lower.endswith((".html", ".htm")):
        return read_html(path)
    if lower.endswith(".pdf"):
        return read_pdf(path)
    if lower.endswith((".xlsx", ".xlsm")):
        return read_xlsx(path)
    # Unknown extension: treat as text so nothing silently disappears.
    return read_markdown(path)
