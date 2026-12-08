"""LanceDB persistence + hybrid (BM25 + vector) retrieval with RRF fusion.

Table ``af_corpus_chunks`` stores one row per chunk. ``corpus_id`` isolates
independent domain corpora, so a single database can host many industries.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Sequence

import pyarrow as pa

from embedder import Embedder, Tokenizer, stable_chunk_id, stable_doc_id

TABLE_NAME = "af_corpus_chunks"
DOCS_TABLE = "af_corpus_docs"
RRF_K = 60


def _field(name: str, typ, **kwargs):
    return pa.field(name, typ, **kwargs)


def build_schema(dim: int) -> pa.Schema:
    return pa.schema(
        [
            _field("corpus_id", pa.string()),
            _field("chunk_id", pa.string()),
            _field("doc_id", pa.string()),
            _field("doc_title", pa.string()),
            _field("rel_path", pa.string()),
            _field("entity", pa.string()),
            _field("entity_code", pa.string()),
            _field("period", pa.string()),
            _field("category", pa.string()),
            _field("source_level", pa.string()),
            _field("section_path", pa.string()),
            _field("unit_header", pa.string()),
            _field("extra_meta_json", pa.string()),
            _field("line_start", pa.int32()),
            _field("line_end", pa.int32()),
            _field("char_start", pa.int32()),
            _field("char_end", pa.int32()),
            _field("content", pa.string()),
            _field("fts_text", pa.string()),
            _field("vector", pa.list_(pa.float32(), dim)),
        ]
    )


def build_docs_schema() -> pa.Schema:
    """One row per source document: the exact normalized text used for offsets."""
    return pa.schema(
        [
            _field("corpus_id", pa.string()),
            _field("doc_id", pa.string()),
            _field("doc_title", pa.string()),
            _field("rel_path", pa.string()),
            _field("entity", pa.string()),
            _field("entity_code", pa.string()),
            _field("period", pa.string()),
            _field("category", pa.string()),
            _field("source_level", pa.string()),
            _field("content", pa.string()),
        ]
    )


def escape_sql(value: str) -> str:
    return value.replace("'", "''")


def build_where(corpus_id: str, filters: Optional[Dict[str, str]]) -> str:
    clauses = [f"corpus_id = '{escape_sql(corpus_id)}'"]
    filters = filters or {}
    mapping = {
        "entity": "entity",
        "entityCode": "entity_code",
        "entity_code": "entity_code",
        "period": "period",
        "category": "category",
        "sourceLevel": "source_level",
        "source_level": "source_level",
    }
    for key, column in mapping.items():
        value = filters.get(key)
        if value:
            clauses.append(f"{column} = '{escape_sql(str(value))}'")
    return " AND ".join(clauses)


@dataclass
class SearchHit:
    row: dict
    score: float

    def as_dict(self) -> dict:
        row = self.row
        return {
            "chunkId": row["chunk_id"],
            "docId": row["doc_id"],
            "docTitle": row["doc_title"],
            "entity": row["entity"],
            "entityCode": row["entity_code"],
            "period": row["period"],
            "category": row["category"],
            "sourceLevel": row["source_level"],
            "sectionPath": row["section_path"],
            "unitHeader": row["unit_header"],
            "lineStart": row["line_start"],
            "lineEnd": row["line_end"],
            "charStart": row["char_start"],
            "charEnd": row["char_end"],
            "score": round(self.score, 6),
            "content": row["content"],
        }


class Store:
    def __init__(
        self,
        db_path: str,
        dim: int,
        tokenizer: Tokenizer,
        embedder: Embedder,
    ):
        import lancedb

        self.path = Path(db_path)
        self.path.mkdir(parents=True, exist_ok=True)
        self.dim = dim
        self.tokenizer = tokenizer
        self.embedder = embedder
        self.db = lancedb.connect(str(self.path))

    # -- writes -----------------------------------------------------------
    def table(self):
        return self.db.open_table(TABLE_NAME)

    def has_table(self) -> bool:
        return TABLE_NAME in self.db.table_names()

    def ensure_table(self):
        if self.has_table():
            return self.table()
        schema = build_schema(self.dim)
        empty = pa.Table.from_pylist([], schema=schema)
        return self.db.create_table(TABLE_NAME, data=empty)

    def ensure_docs_table(self):
        if DOCS_TABLE in self.db.table_names():
            return self.db.open_table(DOCS_TABLE)
        empty = pa.Table.from_pylist([], schema=build_docs_schema())
        return self.db.create_table(DOCS_TABLE, data=empty)

    def upsert_doc_text(
        self,
        corpus_id: str,
        rel_path: str,
        text: str,
        columns: dict,
        source_level: str,
    ):
        """Persist the exact normalized text so AF can sign evidence offsets."""
        doc_id = stable_doc_id(rel_path)
        table = self.ensure_docs_table()
        row = (
                {
                    "corpus_id": corpus_id,
                    "doc_id": doc_id,
                    "doc_title": columns.get("_title", ""),
                    "rel_path": rel_path,
                    "entity": columns.get("entity", ""),
                    "entity_code": columns.get("entity_code", ""),
                    "period": columns.get("period", ""),
                    "category": columns.get("category", "document"),
                    "source_level": source_level,
                    "content": text,
                }
        )
        if not self._merge_upsert(table, [row], "doc_id"):
            table.delete(
                f"corpus_id = '{escape_sql(corpus_id)}' AND doc_id = '{escape_sql(doc_id)}'"
            )
            table.add([row])

    def document_content(self, corpus_id: str, doc_id: str) -> Optional[dict]:
        if DOCS_TABLE not in self.db.table_names():
            return None
        rows = (
            self.db.open_table(DOCS_TABLE)
            .search()
            .where(
                f"corpus_id = '{escape_sql(corpus_id)}' AND doc_id = '{escape_sql(doc_id)}'"
            )
            .limit(1)
            .to_list()
        )
        if not rows:
            return None
        row = rows[0]
        return {
            "docId": row["doc_id"],
            "docTitle": row["doc_title"],
            "relPath": row["rel_path"],
            "entity": row["entity"],
            "entityCode": row["entity_code"],
            "period": row["period"],
            "category": row["category"],
            "sourceLevel": row["source_level"],
            "content": row["content"],
            "charLength": len(row["content"]),
        }

    def drop_corpus(self, corpus_id: str):
        if not self.has_table():
            return
        self.table().delete(f"corpus_id = '{escape_sql(corpus_id)}'")

    def existing_doc_ids(self, corpus_id: str) -> set:
        if not self.has_table():
            return set()
        rows = (
            self.table()
            .search()
            .where(f"corpus_id = '{escape_sql(corpus_id)}'")
            .select(["doc_id"])
            .limit(1_000_000)
            .to_list()
        )
        return {row["doc_id"] for row in rows}

    def upsert_document(self, corpus_id: str, rel_path: str, rows: List[dict]) -> int:
        """Replace all chunks of one document and return the written count.

        Prefer a keyed merge so a reader never observes the document deleted but
        not yet re-added; fall back to delete-then-add only on older LanceDB
        versions that lack ``merge_insert``.
        """
        table = self.ensure_table()
        doc_id = stable_doc_id(rel_path)
        if not rows:
            table.delete(
                f"corpus_id = '{escape_sql(corpus_id)}' AND doc_id = '{escape_sql(doc_id)}'"
            )
            return 0
        if self._merge_upsert(table, rows, "chunk_id"):
            stale = (
                f"corpus_id = '{escape_sql(corpus_id)}' AND doc_id = '{escape_sql(doc_id)}'"
            )
            fresh_ids = [row["chunk_id"] for row in rows]
            # Remove chunks of this document that the new version no longer
            # produces (shorter document) without touching the new ones.
            try:
                table.delete(
                    stale
                    + " AND chunk_id NOT IN ("
                    + ",".join("'" + escape_sql(cid) + "'" for cid in fresh_ids)
                    + ")"
                )
            except Exception:
                pass
            return len(rows)
        table.delete(
            f"corpus_id = '{escape_sql(corpus_id)}' AND doc_id = '{escape_sql(doc_id)}'"
        )
        table.add(rows)
        return len(rows)

    @staticmethod
    def _merge_upsert(table, rows: List[dict], key: str) -> bool:
        """Keyed upsert when supported; returns False so callers can fall back."""
        try:
            (
                table.merge_insert(key)
                .when_matched_update_all()
                .when_not_matched_insert_all()
                .execute(rows)
            )
            return True
        except (AttributeError, TypeError):
            return False
        except Exception:
            # A merge failure must not silently drop the document: fall back.
            return False

    def build_indexes(self):
        if not self.has_table():
            return
        table = self.table()
        try:
            # Newer LanceDB provides native FTS; positions enable phrase queries.
            table.create_fts_index("fts_text", with_position=True, replace=True)
        except TypeError:
            table.create_fts_index("fts_text", replace=True)
        try:
            count = table.count_rows()
            if count >= 256:
                table.create_index(
                    metric="cosine",
                    vector_column_name="vector",
                    index_type="IVF_FLAT",
                    replace=True,
                )
        except Exception:
            # Flat search still works for small/experimental corpora.
            pass

    # -- reads ------------------------------------------------------------
    def corpus_stats(self) -> Dict[str, dict]:
        if not self.has_table():
            return {}
        rows = self.table().search().limit(1_000_000).to_list()
        stats: Dict[str, dict] = {}
        docs = {}
        for row in rows:
            entry = stats.setdefault(
                row["corpus_id"], {"chunks": 0, "docs": set(), "categories": set()}
            )
            entry["chunks"] += 1
            entry["docs"].add(row["doc_id"])
            entry["categories"].add(row["category"])
        out = {}
        for corpus_id, entry in stats.items():
            out[corpus_id] = {
                "corpusId": corpus_id,
                "chunks": entry["chunks"],
                "documents": len(entry["docs"]),
                "categories": sorted(entry["categories"]),
            }
        return out

    def list_docs(
        self,
        corpus_id: str,
        entity: str = "",
        period: str = "",
        category: str = "",
    ) -> List[dict]:
        if not self.has_table():
            return []
        filters = {"entity": entity, "period": period, "category": category}
        where = build_where(corpus_id, filters)
        rows = self.table().search().where(where).limit(1_000_000).to_list()
        docs: Dict[str, dict] = {}
        for row in rows:
            doc = docs.setdefault(
                row["doc_id"],
                {
                    "docId": row["doc_id"],
                    "docTitle": row["doc_title"],
                    "relPath": row["rel_path"],
                    "entity": row["entity"],
                    "entityCode": row["entity_code"],
                    "period": row["period"],
                    "category": row["category"],
                    "sourceLevel": row["source_level"],
                    "sections": [],
                    "chunks": 0,
                },
            )
            doc["chunks"] += 1
            section = row["section_path"]
            if section and section not in doc["sections"]:
                doc["sections"].append(section)
        return sorted(docs.values(), key=lambda d: (d["entity"], d["period"], d["docTitle"]))

    def slice(self, corpus_id: str, doc_id: str, char_start: int, max_chars: int) -> Optional[dict]:
        if not self.has_table():
            return None
        where = (
            f"corpus_id = '{escape_sql(corpus_id)}' AND doc_id = '{escape_sql(doc_id)}'"
        )
        rows = self.table().search().where(where).limit(1_000_000).to_list()
        if not rows:
            return None
        rows.sort(key=lambda r: r["char_start"])
        end = char_start + max_chars
        picked = [
            row
            for row in rows
            if row["char_end"] >= char_start and row["char_start"] <= end
        ]
        if not picked:
            # Fall back to the nearest chunk after the requested offset.
            following = [row for row in rows if row["char_start"] >= char_start]
            picked = following[:1]
        if not picked:
            return None
        return {
            "docId": doc_id,
            "charStart": picked[0]["char_start"],
            "charEnd": picked[-1]["char_end"],
            "content": "\n\n".join(row["content"] for row in picked),
        }

    # -- search -----------------------------------------------------------
    def _fts(self, query: str, where: str, limit: int) -> List[dict]:
        fts_query = self.tokenizer.query(query)
        try:
            return (
                self.table()
                .search(fts_query, query_type="fts", fts_columns="fts_text")
                .where(where)
                .limit(limit)
                .to_list()
            )
        except Exception:
            return []

    def _vector(self, query: str, where: str, limit: int) -> List[dict]:
        vectors = self.embedder.embed([query])
        if not vectors:
            return []
        try:
            return (
                self.table()
                .search(vectors[0], vector_column_name="vector")
                .where(where)
                .limit(limit)
                .to_list()
            )
        except Exception:
            return []

    def _expand_hit(
        self,
        corpus_id: str,
        row: dict,
        doc_chunks_cache: Dict[str, List[dict]],
        doc_text_cache: Dict[str, Optional[str]],
        max_expanded_chars: int,
    ) -> dict:
        doc_id = row["doc_id"]
        if doc_id not in doc_chunks_cache:
            where = (
                f"corpus_id = '{escape_sql(corpus_id)}' AND doc_id = '{escape_sql(doc_id)}'"
            )
            doc_rows = self.table().search().where(where).limit(100_000).to_list()
            doc_rows.sort(key=lambda r: r["char_start"])
            doc_chunks_cache[doc_id] = doc_rows
        doc_rows = doc_chunks_cache[doc_id]
        idx = next((i for i, r in enumerate(doc_rows) if r["chunk_id"] == row["chunk_id"]), -1)
        if idx < 0:
            return row

        section = row.get("section_path", "")
        lo = idx
        hi = idx
        cur_start = int(row["char_start"])
        cur_end = int(row["char_end"])

        # Prefer expanding forward first (tables and lists usually continue downward),
        # then backward by at most 1 adjacent chunk in the same section.
        if hi + 1 < len(doc_rows):
            nxt = doc_rows[hi + 1]
            if nxt.get("section_path", "") == section:
                cand_end = int(nxt["char_end"])
                if cand_end - cur_start <= max_expanded_chars:
                    hi += 1
                    cur_end = cand_end
        if lo > 0:
            prv = doc_rows[lo - 1]
            if prv.get("section_path", "") == section:
                cand_start = int(prv["char_start"])
                if cur_end - cand_start <= max_expanded_chars:
                    lo -= 1
                    cur_start = cand_start
        if lo == idx and hi == idx:
            return row

        if doc_id not in doc_text_cache:
            doc = self.document_content(corpus_id, doc_id)
            doc_text_cache[doc_id] = doc["content"] if doc else None
        full_text = doc_text_cache[doc_id]
        merged = dict(row)
        merged["char_start"] = cur_start
        merged["char_end"] = cur_end
        merged["line_start"] = int(doc_rows[lo]["line_start"])
        merged["line_end"] = int(doc_rows[hi]["line_end"])
        if not merged.get("unit_header"):
            for i in range(lo, hi + 1):
                if doc_rows[i].get("unit_header"):
                    merged["unit_header"] = doc_rows[i]["unit_header"]
                    break
        if full_text is not None and 0 <= cur_start < cur_end <= len(full_text):
            merged["content"] = full_text[cur_start:cur_end]
        else:
            merged["content"] = "\n\n".join(doc_rows[i]["content"] for i in range(lo, hi + 1))
        return merged

    def search(
        self,
        corpus_id: str,
        query: str,
        filters: Optional[Dict[str, str]] = None,
        top_k: int = 6,
        mode: str = "hybrid",
        expand_neighbors: bool = False,
        max_expanded_chars: int = 3600,
    ) -> List[SearchHit]:
        if not self.has_table() or not query.strip():
            return []
        where = build_where(corpus_id, filters)
        pool = max(top_k * 4, 20)
        fts_rows: List[dict] = []
        vector_rows: List[dict] = []
        if mode in ("hybrid", "fts"):
            fts_rows = self._fts(query, where, pool)
        if mode in ("hybrid", "vector"):
            vector_rows = self._vector(query, where, pool)

        fused: Dict[str, float] = {}
        by_id: Dict[str, dict] = {}
        for rows in (fts_rows, vector_rows):
            for rank, row in enumerate(rows):
                key = row["chunk_id"]
                by_id[key] = row
                fused[key] = fused.get(key, 0.0) + 1.0 / (RRF_K + rank + 1)
        ranked = sorted(fused.items(), key=lambda item: item[1], reverse=True)
        selected = [(by_id[key], score) for key, score in ranked[:top_k]]
        if not expand_neighbors:
            return [SearchHit(row, score) for row, score in selected]
        doc_chunks_cache: Dict[str, List[dict]] = {}
        doc_text_cache: Dict[str, Optional[str]] = {}
        cap = max(800, min(int(max_expanded_chars or 3600), 8000))
        out: List[SearchHit] = []
        seen_spans = set()
        for row, score in selected:
            expanded = self._expand_hit(
                corpus_id, row, doc_chunks_cache, doc_text_cache, cap
            )
            span_key = (expanded["doc_id"], int(expanded["char_start"]), int(expanded["char_end"]))
            if span_key in seen_spans:
                continue
            seen_spans.add(span_key)
            out.append(SearchHit(expanded, score))
        return out
