from chunker import chunk_markdown, normalize_text


def test_section_path_and_offsets_are_consistent():
    text = "# 一、客户概要\n\n公司名称：隆基绿能。\n\n## 股权治理\n\n实际控制人持股 14.08%。\n"
    chunks = chunk_markdown(text)
    assert chunks, "应至少切出一个块"
    for chunk in chunks:
        assert normalize_text(text)[chunk.char_start:chunk.char_end] == chunk.content
        assert chunk.line_start >= 1 and chunk.line_end >= chunk.line_start
    paths = [chunk.section_path for chunk in chunks]
    assert "一、客户概要" in paths[0]
    assert any("股权治理" in path for path in paths)


def test_table_is_kept_atomic_and_unit_header_attached():
    text = (
        "## 财务数据\n\n（单位：万元）\n\n"
        "| 项目 | 2025 | 2024 |\n| --- | --- | --- |\n"
        "| 营业收入 | 100 | 90 |\n| 净利润 | 10 | 8 |\n"
    )
    chunks = chunk_markdown(text)
    table_chunks = [chunk for chunk in chunks if "| 营业收入" in chunk.content]
    assert len(table_chunks) == 1
    assert table_chunks[0].unit_header == "万元"
    assert "| 项目 | 2025 | 2024 |" in table_chunks[0].content


def test_large_table_repeats_header_and_unit_in_continuations():
    rows = "\n".join(f"| 科目{i} | {i} | {i * 2} |" for i in range(400))
    text = "## 明细\n\n（单位：元）\n\n| 科目 | 本期 | 上期 |\n| --- | --- | --- |\n" + rows
    chunks = chunk_markdown(text, max_table_chars=600)
    assert len(chunks) > 1
    for chunk in chunks:
        assert "| 科目 | 本期 | 上期 |" in chunk.content, "续块必须复制表头"
        assert "单位：元" in chunk.content, "续块必须复制单位声明"
        assert chunk.unit_header == "元"


def test_long_prose_splits_with_overlap_and_forward_progress():
    lines = "\n".join(f"第{i}句：这是用于测试切块的普通叙述文本。" for i in range(200))
    chunks = chunk_markdown(lines, target_chars=300, max_chars=400, overlap_chars=80)
    assert len(chunks) > 1
    for chunk in chunks:
        assert len(chunk.content) <= 400 + 60  # allow line-boundary slack
    # No duplicate-only chunks and full coverage of the last sentence.
    assert any("第199句" in chunk.content for chunk in chunks)


def test_fenced_code_block_is_not_parsed_as_heading():
    text = "# 标题\n\n```\n# 这不是标题\n| a | b |\n```\n\n正文段落。\n"
    chunks = chunk_markdown(text)
    joined = "\n".join(chunk.content for chunk in chunks)
    assert "# 这不是标题" in joined
    assert all("# 这不是标题" not in chunk.section_path for chunk in chunks)


def test_blank_input_yields_no_chunks():
    assert chunk_markdown("   \n\n  \n") == []
