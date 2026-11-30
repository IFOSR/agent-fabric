"""Load a domain-provided ``rag-profile.yaml`` (corpus layout + metadata rules).

The profile is the only place that knows a domain's directory layout. The
service itself stays domain-agnostic: it maps matched path groups onto the
fixed generic columns (entity / entity_code / period / category) and keeps
everything else in ``extra_meta_json``.
"""

from __future__ import annotations

import os
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional

import yaml

GENERIC_KEYS = {
    "entity": "entity",
    "entity_code": "entity_code",
    "entityCode": "entity_code",
    "period": "period",
    "category": "category",
}


@dataclass
class SourceRule:
    glob: str
    category: str = "document"
    source_level: str = "C"
    pattern: Optional[str] = None
    title: Optional[str] = None
    metadata: Dict[str, str] = field(default_factory=dict)

    def match(self, rel_path: str) -> Optional[dict]:
        """Match a corpus-relative path; return generic columns + extra meta."""
        if self.pattern:
            match = re.search(self.pattern, rel_path)
            if not match:
                return None
            groups = {k: (v or "") for k, v in match.groupdict().items()}
        else:
            groups = {}
        columns = {
            "entity": "",
            "entity_code": "",
            "period": "",
            "category": self.category,
        }
        extra: Dict[str, str] = dict(self.metadata)
        for key, value in groups.items():
            target = GENERIC_KEYS.get(key)
            if target:
                columns[target] = value
            else:
                extra[key] = value
        if not columns["category"]:
            columns["category"] = self.category
        title = self.title
        if title:
            merged = {**columns, **extra}
            try:
                columns["_title"] = title.format(**merged)
            except (KeyError, IndexError):
                columns["_title"] = title
        return {"columns": columns, "extra": extra}


@dataclass
class ChunkingConfig:
    target_chars: int = 900
    max_chars: int = 1400
    overlap_chars: int = 120
    max_table_chars: int = 1800


@dataclass
class RagProfile:
    corpus_id: str
    data_root: str
    sources: List[SourceRule]
    chunking: ChunkingConfig = field(default_factory=ChunkingConfig)
    embedding_model: str = "BAAI/bge-small-zh-v1.5"
    embedding_dim: int = 512
    custom_dict_path: Optional[str] = None

    @property
    def root(self) -> Path:
        return Path(self.data_root).expanduser().resolve()


def load_profile(path: str) -> RagProfile:
    raw = yaml.safe_load(Path(path).read_text(encoding="utf-8")) or {}
    corpus_id = raw.get("corpusId") or raw.get("corpus_id")
    if not corpus_id:
        raise ValueError("rag-profile.yaml 缺少 corpusId")
    data_root = os.environ.get("AF_RAG_DATA_ROOT") or raw.get("dataRoot") or raw.get("data_root")
    if not data_root:
        raise ValueError("rag-profile.yaml 缺少 dataRoot")
    # dataRoot may be relative to the profile file's directory.
    if not Path(data_root).is_absolute():
        data_root = str((Path(path).resolve().parent / data_root).resolve())
    sources = []
    for item in raw.get("sources", []):
        if "glob" not in item:
            raise ValueError("sources 条目缺少 glob")
        sources.append(
            SourceRule(
                glob=item["glob"],
                category=item.get("category", "document"),
                source_level=item.get("sourceLevel") or item.get("source_level") or "C",
                pattern=item.get("pattern"),
                title=item.get("title"),
                metadata=dict(item.get("metadata") or {}),
            )
        )
    if not sources:
        raise ValueError("rag-profile.yaml 未声明任何 sources")
    chunk_raw = raw.get("chunking") or {}
    chunking = ChunkingConfig(
        target_chars=int(chunk_raw.get("targetChars", 900)),
        max_chars=int(chunk_raw.get("maxChars", 1400)),
        overlap_chars=int(chunk_raw.get("overlapChars", 120)),
        max_table_chars=int(chunk_raw.get("maxTableChars", 1800)),
    )
    embedd_raw = raw.get("embedding") or {}
    return RagProfile(
        corpus_id=corpus_id,
        data_root=data_root,
        sources=sources,
        chunking=chunking,
        embedding_model=embedd_raw.get("model", "BAAI/bge-small-zh-v1.5"),
        embedding_dim=int(embedd_raw.get("dim", 512)),
        custom_dict_path=raw.get("customDictPath"),
    )


def _glob_static_prefix(glob: str) -> str:
    """Return the literal directory prefix of a glob (before the first wildcard)."""
    for index, char in enumerate(glob):
        if char in "*?[":
            head = glob[:index]
            return head.rsplit("/", 1)[0] + "/" if "/" in head else ""
    return ""


def map_document(profile: RagProfile, rel_path: str) -> Optional[dict]:
    """Find the first source rule whose glob matches, then apply its regex."""
    from pathlib import PurePosixPath

    for rule in profile.sources:
        if not PurePosixPath(rel_path).match(rule.glob):
            continue
        # Apply the extraction regex to the path *within* the glob's directory
        # so anchored patterns stay stable across corpus roots.
        prefix = _glob_static_prefix(rule.glob)
        sub_path = rel_path[len(prefix):] if prefix and rel_path.startswith(prefix) else rel_path
        matched = rule.match(sub_path) or rule.match(rel_path)
        if matched is None:
            continue
        matched["source_level"] = rule.source_level
        matched["category"] = rule.category if not matched["columns"].get("category") else matched["columns"]["category"]
        return matched
    return None
