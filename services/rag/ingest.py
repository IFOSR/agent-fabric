"""Offline corpus ingestion into LanceDB.

Usage:
    python ingest.py --profile ../packages/photovoltaic-credit/rag-profile.yaml \
        --db ../../var-rust/rag/lancedb [--rebuild] [--no-embed] [--limit N]

The ingester is domain-agnostic: it only understands the generic
``rag-profile.yaml`` contract (globs, category, source level, path regex).
"""

from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path
from typing import Dict, List

from chunker import chunk_markdown, read_document
from embedder import Embedder, Tokenizer, stable_doc_id
from profile import RagProfile, load_profile, map_document
from store import Store

REPO_ROOT = Path(__file__).resolve().parent


def iter_files(profile: RagProfile):
    root = profile.root
    if not root.exists():
        raise SystemExit(f"语料根目录不存在：{root}")
    seen = set()
    for rule in profile.sources:
        for path in sorted(root.glob(rule.glob)):
            if not path.is_file():
                continue
            rel = path.relative_to(root).as_posix()
            if rel in seen:
                continue
            seen.add(rel)
            yield path, rel


def build_rows(
    profile: RagProfile,
    tokenizer: Tokenizer,
    embedder: Embedder,
    rel_path: str,
    text: str,
    matched: dict,
) -> List[dict]:
    columns = dict(matched["columns"])
    title = columns.pop("_title", "") or Path(rel_path).stem
    doc_id = stable_doc_id(rel_path)
    chunks = chunk_markdown(
        text,
        target_chars=profile.chunking.target_chars,
        max_chars=profile.chunking.max_chars,
        overlap_chars=profile.chunking.overlap_chars,
        max_table_chars=profile.chunking.max_table_chars,
    )
    if not chunks:
        return []
    contents = [chunk.content for chunk in chunks]
    fts_texts = [tokenizer.fts_text(content) for content in contents]
    vectors = embedder.embed(contents)
    rows: List[dict] = []
    for index, chunk in enumerate(chunks):
        row = {
            "corpus_id": profile.corpus_id,
            "chunk_id": "",
            "doc_id": doc_id,
            "doc_title": title,
            "rel_path": rel_path,
            "entity": columns.get("entity", ""),
            "entity_code": columns.get("entity_code", ""),
            "period": columns.get("period", ""),
            "category": columns.get("category", "document"),
            "source_level": matched.get("source_level", "C"),
            "section_path": chunk.section_path,
            "unit_header": chunk.unit_header,
            "extra_meta_json": json.dumps(matched["extra"], ensure_ascii=False),
            "line_start": chunk.line_start,
            "line_end": chunk.line_end,
            "char_start": chunk.char_start,
            "char_end": chunk.char_end,
            "content": chunk.content,
            "fts_text": fts_texts[index],
            "vector": vectors[index] if vectors else None,
        }
        from store import escape_sql  # local import to avoid cycle at module load

        from embedder import stable_chunk_id

        row["chunk_id"] = stable_chunk_id(
            profile.corpus_id, doc_id, chunk.char_start, chunk.char_end
        )
        rows.append(row)
    return rows


def main(argv: List[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="AF offline RAG ingester")
    parser.add_argument("--profile", required=True, help="领域 rag-profile.yaml 路径")
    parser.add_argument("--db", default=str(REPO_ROOT / "../../var-rust/rag/lancedb"))
    parser.add_argument("--rebuild", action="store_true", help="清空该语料库后重灌")
    parser.add_argument("--no-embed", action="store_true", help="仅建 BM25 索引")
    parser.add_argument("--limit", type=int, default=0, help="仅处理前 N 个文件（调试）")
    parser.add_argument("--batch-files", type=int, default=20)
    args = parser.parse_args(argv)

    profile = load_profile(args.profile)
    tokenizer = Tokenizer(profile.custom_dict_path)
    embedder = Embedder(profile.embedding_model, profile.embedding_dim, enabled=not args.no_embed)
    store = Store(args.db, profile.embedding_dim, tokenizer, embedder)

    if args.rebuild:
        store.drop_corpus(profile.corpus_id)

    files = list(iter_files(profile))
    if args.limit:
        files = files[: args.limit]
    started = time.time()
    total_chunks = 0
    processed = 0
    skipped = 0
    for path, rel in files:
        matched = map_document(profile, rel)
        if matched is None:
            skipped += 1
            continue
        try:
            text = read_document(str(path))
        except Exception as exc:  # keep going: one bad file must not stop ingest
            print(f"[skip] {rel}: {type(exc).__name__}: {exc}", file=sys.stderr)
            skipped += 1
            continue
        rows = build_rows(profile, tokenizer, embedder, rel, text, matched)
        count = store.upsert_document(profile.corpus_id, rel, rows)
        # Keep the exact normalized text so AF can sign precise evidence offsets.
        store.upsert_doc_text(
            profile.corpus_id, rel, text, matched["columns"], matched.get("source_level", "C")
        )
        total_chunks += count
        processed += 1
        if processed % args.batch_files == 0:
            print(
                f"[{processed}/{len(files)}] {rel} → {count} chunks"
                f"（累计 {total_chunks}）",
                file=sys.stderr,
            )

    store.build_indexes()
    elapsed = time.time() - started
    stats = store.corpus_stats().get(profile.corpus_id, {})
    print(
        json.dumps(
            {
                "corpusId": profile.corpus_id,
                "files": len(files),
                "processed": processed,
                "skipped": skipped,
                "chunks": total_chunks,
                "documents": stats.get("documents", 0),
                "embedding": embedder.status,
                "elapsedSeconds": round(elapsed, 2),
                "db": str(Path(args.db).resolve()),
            },
            ensure_ascii=False,
            indent=2,
        )
    )
    if embedder.status.get("error"):
        print(
            "警告：向量模型不可用，已退化为 BM25-only 检索。"
            f"原因：{embedder.status['error']}",
            file=sys.stderr,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
