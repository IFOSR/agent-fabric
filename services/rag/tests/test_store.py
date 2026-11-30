from pathlib import Path

from embedder import Embedder, Tokenizer
from ingest import build_rows
from profile import SourceRule, RagProfile, ChunkingConfig
from store import Store


def _profile() -> RagProfile:
    return RagProfile(
        corpus_id="test-corpus",
        data_root=".",
        sources=[
            SourceRule(
                glob="**/*",
                category="annual_report",
                source_level="A",
                pattern=r"^(?P<entity>[^/]+)_(?P<entityCode>\d+)/(?P<period>\d{4})年度报告\.md$",
                title="{entity}{period}年年度报告",
            )
        ],
        chunking=ChunkingConfig(),
        embedding_model="BAAI/bge-small-zh-v1.5",
        embedding_dim=512,
    )


def _rows(profile, tokenizer, embedder, rel, text):
    matched = profile.sources[0].match(rel)
    matched["source_level"] = "A"
    return build_rows(profile, tokenizer, embedder, rel, text, matched)


def test_bm25_search_roundtrip(tmp_path):
    profile = _profile()
    tokenizer = Tokenizer()
    embedder = Embedder(profile.embedding_model, profile.embedding_dim, enabled=False)
    store = Store(str(tmp_path / "db"), profile.embedding_dim, tokenizer, embedder)

    doc_a = "## 财务数据\n\n（单位：万元）\n\n| 项目 | 2025 |\n| --- | --- |\n| 资产负债率 | 64.43 |\n"
    doc_b = "## 行业数据\n\n2025 年全国光伏新增装机同比增长 12%。\n"
    store.upsert_document(
        profile.corpus_id, "隆基绿能_601012/2025年度报告.md",
        _rows(profile, tokenizer, embedder, "隆基绿能_601012/2025年度报告.md", doc_a),
    )
    store.upsert_document(
        profile.corpus_id, "通威股份_600438/2025年度报告.md",
        _rows(profile, tokenizer, embedder, "通威股份_600438/2025年度报告.md", doc_b),
    )
    store.build_indexes()

    hits = store.search(profile.corpus_id, "资产负债率", {}, top_k=5, mode="fts")
    assert hits, "BM25 应命中财务表"
    assert hits[0].row["entity"] == "隆基绿能"
    assert hits[0].row["unit_header"] == "万元"

    filtered = store.search(profile.corpus_id, "新增装机", {"entity": "隆基绿能"}, top_k=5, mode="fts")
    assert filtered == [], "元数据过滤必须排除其他主体"

    other = store.search(profile.corpus_id, "新增装机", {"entity": "通威股份"}, top_k=5, mode="fts")
    assert other and other[0].row["entity"] == "通威股份"


def test_reingest_replaces_document(tmp_path):
    profile = _profile()
    tokenizer = Tokenizer()
    embedder = Embedder(profile.embedding_model, profile.embedding_dim, enabled=False)
    store = Store(str(tmp_path / "db"), profile.embedding_dim, tokenizer, embedder)
    rel = "隆基绿能_601012/2025年度报告.md"
    store.upsert_document(profile.corpus_id, rel, _rows(profile, tokenizer, embedder, rel, "旧内容 营业收入 100"))
    store.upsert_document(profile.corpus_id, rel, _rows(profile, tokenizer, embedder, rel, "新内容 营业收入 200"))
    chunks = store.table().search().where(f"corpus_id = '{profile.corpus_id}'").limit(100).to_list()
    assert len(chunks) >= 1
    assert all("旧内容" not in row["content"] for row in chunks)
    assert any("新内容" in row["content"] for row in chunks)


def test_slice_returns_original_context(tmp_path):
    profile = _profile()
    tokenizer = Tokenizer()
    embedder = Embedder(profile.embedding_model, profile.embedding_dim, enabled=False)
    store = Store(str(tmp_path / "db"), profile.embedding_dim, tokenizer, embedder)
    rel = "隆基绿能_601012/2025年度报告.md"
    text = "## 财务数据\n\n营业收入 100 万元。\n\n净利润 10 万元。\n"
    store.upsert_document(profile.corpus_id, rel, _rows(profile, tokenizer, embedder, rel, text))
    docs = store.list_docs(profile.corpus_id)
    assert docs and docs[0]["entity"] == "隆基绿能"
    doc_id = docs[0]["docId"]
    sliced = store.slice(profile.corpus_id, doc_id, 0, 4000)
    assert sliced is not None
    assert "营业收入" in sliced["content"] or "净利润" in sliced["content"]


def test_neighbor_expansion_merges_adjacent_same_section_chunks_only(tmp_path):
    profile = RagProfile(
        corpus_id="test-expand",
        data_root=".",
        sources=_profile().sources,
        chunking=ChunkingConfig(target_chars=120, max_chars=160, overlap_chars=0, max_table_chars=200),
        embedding_model="BAAI/bge-small-zh-v1.5",
        embedding_dim=512,
    )
    tokenizer = Tokenizer()
    embedder = Embedder(profile.embedding_model, profile.embedding_dim, enabled=False)
    store = Store(str(tmp_path / "db"), profile.embedding_dim, tokenizer, embedder)
    rel = "隆基绿能_601012/2025年度报告.md"
    doc = (
        "## 资产负债表\n\n"
        "单位：元 币种：人民币\n\n"
        "流动资产合计：91,058,312,814.98。" + "补充说明" * 35 + "\n\n"
        "流动负债合计：70,544,047,640.81。" + "详细附注" * 35 + "\n\n"
        "## 其他章节\n\n"
        "跨章节内容不应并入：999,999,999.00。\n"
    )
    matched = profile.sources[0].match(rel)
    matched["source_level"] = "A"
    store.upsert_document(profile.corpus_id, rel, _rows(profile, tokenizer, embedder, rel, doc))
    store.upsert_doc_text(profile.corpus_id, rel, doc, matched["columns"], "A")
    store.build_indexes()

    hits = store.search(
        profile.corpus_id,
        "流动资产合计",
        {},
        top_k=2,
        mode="fts",
        expand_neighbors=True,
        max_expanded_chars=1200,
    )
    assert hits, "应命中资产负债表"
    content = hits[0].row["content"]
    assert "91,058,312,814.98" in content
    assert "70,544,047,640.81" in content, "同章节相邻续块应一并合并返回"
    assert "跨章节内容不应并入" not in content, "邻块扩展不得跨章节"
    assert doc[hits[0].row["char_start"]:hits[0].row["char_end"]] == content
