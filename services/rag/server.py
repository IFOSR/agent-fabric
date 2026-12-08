"""FastAPI service exposing the domain-agnostic RAG contract.

Endpoints:
    GET  /health
    GET  /v1/docs
    POST /v1/search
    GET  /v1/docs/{docId}/slice
"""

from __future__ import annotations

import os
from typing import Dict, List, Optional

from fastapi import FastAPI, HTTPException
from pydantic import BaseModel, Field

from embedder import Embedder, Tokenizer
from profile import RagProfile, load_profile
from store import Store


def _profile_paths() -> List[str]:
    raw = os.environ.get("AF_RAG_PROFILES", "")
    return [part.strip() for part in raw.split(",") if part.strip()]


class SearchRequest(BaseModel):
    corpusId: str
    query: str = Field(min_length=1)
    filters: Dict[str, str] = Field(default_factory=dict)
    topK: int = 6
    mode: str = "hybrid"
    expandNeighbors: bool = True
    maxExpandedChars: int = 3600


def create_app(
    db_path: Optional[str] = None,
    profile_paths: Optional[List[str]] = None,
    embed: Optional[bool] = None,
) -> FastAPI:
    profiles = [load_profile(path) for path in (profile_paths or _profile_paths())]
    if not profiles:
        raise RuntimeError("AF_RAG_PROFILES 未配置任何 rag-profile.yaml")
    db = db_path or os.environ.get("AF_RAG_DB", "var-rust/rag/lancedb")
    embed_enabled = (
        embed
        if embed is not None
        else os.environ.get("AF_RAG_EMBED", "1") not in ("0", "false", "False")
    )
    by_corpus: Dict[str, RagProfile] = {profile.corpus_id: profile for profile in profiles}
    first = profiles[0]
    tokenizer = Tokenizer(first.custom_dict_path)
    embedder = Embedder(first.embedding_model, first.embedding_dim, enabled=embed_enabled)
    store = Store(db, first.embedding_dim, tokenizer, embedder)

    app = FastAPI(title="AF RAG Service", version="1.0.0")
    app.state.store = store
    app.state.profiles = by_corpus

    def require_corpus(corpus_id: str) -> RagProfile:
        profile = by_corpus.get(corpus_id)
        if profile is None:
            raise HTTPException(status_code=404, detail=f"未知 corpusId：{corpus_id}")
        return profile

    @app.get("/health")
    def health():
        # Liveness must stay O(1): corpus statistics scan every chunk row and
        # were the slowest part of a health probe on large corpora.
        return {
            "status": "ok",
            "db": str(store.path),
            "embedding": embedder.status,
            "corpora": [
                {"corpusId": profile.corpus_id, "dataRoot": str(profile.root)}
                for profile in profiles
            ],
        }

    @app.get("/v1/stats")
    def stats():
        counts = store.corpus_stats()
        return {
            "corpora": [
                {
                    "corpusId": profile.corpus_id,
                    "dataRoot": str(profile.root),
                    **counts.get(profile.corpus_id, {"documents": 0, "chunks": 0}),
                }
                for profile in profiles
            ],
        }

    @app.get("/v1/docs")
    def docs(
        corpusId: str,
        entity: str = "",
        period: str = "",
        category: str = "",
    ):
        require_corpus(corpusId)
        return {"corpusId": corpusId, "documents": store.list_docs(corpusId, entity, period, category)}

    @app.post("/v1/search")
    def search(request: SearchRequest):
        require_corpus(request.corpusId)
        top_k = max(1, min(int(request.topK or 6), 50))
        mode = request.mode if request.mode in ("hybrid", "fts", "vector") else "hybrid"
        hits = store.search(
            request.corpusId,
            request.query,
            request.filters,
            top_k,
            mode,
            expand_neighbors=bool(request.expandNeighbors),
            max_expanded_chars=int(request.maxExpandedChars or 3600),
        )
        return {"corpusId": request.corpusId, "query": request.query, "hits": [hit.as_dict() for hit in hits]}

    @app.get("/v1/docs/{docId}/content")
    def doc_content(corpusId: str, docId: str):
        require_corpus(corpusId)
        result = store.document_content(corpusId, docId)
        if result is None:
            raise HTTPException(status_code=404, detail=f"文档 {docId} 不存在")
        return result

    @app.get("/v1/docs/{docId}/slice")
    def slice_doc(corpusId: str, docId: str, charStart: int = 0, maxChars: int = 4000):
        require_corpus(corpusId)
        result = store.slice(corpusId, docId, max(0, charStart), max(1, min(maxChars, 60_000)))
        if result is None:
            raise HTTPException(status_code=404, detail=f"文档 {docId} 不存在或无可读内容")
        return result

    return app


app = None


def _default_app():
    global app
    if app is None:
        app = create_app()
    return app


def main():
    import uvicorn

    host = os.environ.get("AF_RAG_HOST", "127.0.0.1")
    port = int(os.environ.get("AF_RAG_PORT", "8910"))
    uvicorn.run(_default_app(), host=host, port=port, log_level="info")


if __name__ == "__main__":
    main()
