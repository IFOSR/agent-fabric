"""Embedding + Chinese tokenization helpers.

Both are optional at runtime: if ``fastembed`` or its model is unavailable the
service degrades to BM25-only search instead of failing to start.
"""

from __future__ import annotations

import hashlib
import os
from typing import Iterable, List, Optional

import jieba


class Tokenizer:
    def __init__(self, custom_dict_path: Optional[str] = None):
        if custom_dict_path and os.path.exists(custom_dict_path):
            jieba.load_userdict(custom_dict_path)

    def tokens(self, text: str) -> List[str]:
        return [token.strip() for token in jieba.lcut(text) if token.strip()]

    def fts_text(self, text: str) -> str:
        return " ".join(self.tokens(text))

    def query(self, text: str) -> str:
        # Native LanceDB FTS tokenizes on whitespace after jieba pre-segmentation.
        # Drop punctuation-only tokens so user text cannot break the parser.
        parts = []
        for token in self.tokens(text):
            cleaned = "".join(ch for ch in token if ch.isalnum() or "一" <= ch <= "鿿")
            if cleaned:
                parts.append(cleaned)
        return " ".join(parts)


class Embedder:
    """Thin wrapper around fastembed's ONNX encoder."""

    def __init__(self, model_name: str, dim: int, enabled: bool = True):
        self.model_name = model_name
        self.dim = dim
        self.enabled = enabled
        self._model = None
        self._error: Optional[str] = None

    def _load(self):
        if self._model is not None or not self.enabled:
            return self._model
        try:
            from fastembed import TextEmbedding

            self._model = TextEmbedding(model_name=self.model_name)
        except Exception as exc:  # pragma: no cover - depends on runtime env
            self._error = f"{type(exc).__name__}: {exc}"
            self.enabled = False
            self._model = None
        return self._model

    @property
    def status(self) -> dict:
        return {
            "enabled": self.enabled,
            "model": self.model_name,
            "dim": self.dim,
            "error": self._error,
        }

    def embed(self, texts: Iterable[str]) -> List[List[float]]:
        texts = list(texts)
        model = self._load()
        if model is None:
            return []
        vectors = [list(map(float, vector)) for vector in model.embed(texts)]
        for vector in vectors:
            if len(vector) != self.dim:
                raise ValueError(
                    f"嵌入维度 {len(vector)} 与配置 {self.dim} 不一致（模型 {self.model_name}）"
                )
        return vectors


def stable_chunk_id(corpus_id: str, doc_id: str, char_start: int, char_end: int) -> str:
    digest = hashlib.sha256(f"{corpus_id}|{doc_id}|{char_start}|{char_end}".encode("utf-8"))
    return "c_" + digest.hexdigest()[:16]


def stable_doc_id(rel_path: str) -> str:
    digest = hashlib.sha256(rel_path.encode("utf-8")).hexdigest()
    return "doc_" + digest[:16]
