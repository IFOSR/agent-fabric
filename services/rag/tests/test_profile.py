import textwrap
from pathlib import Path

from profile import load_profile, map_document

PROFILE = textwrap.dedent(
    """
    corpusId: demo-cold-chain
    dataRoot: .
    sources:
      - glob: "reports/*/*年度报告.md"
        category: annual_report
        sourceLevel: A
        pattern: '^(?P<entity>[^/]+)_(?P<entityCode>[^/]+)/(?P<period>\\d{4})年度报告\\.md$'
        title: "{entity}{period}年年度报告"
      - glob: "media/*"
        category: media
        sourceLevel: B
      - glob: "summary.xlsx"
        category: summary_table
        sourceLevel: B
    """
)


def _write_profile(tmp_path: Path) -> Path:
    path = tmp_path / "rag-profile.yaml"
    path.write_text(PROFILE, encoding="utf-8")
    return path


def test_annual_report_path_maps_generic_columns(tmp_path):
    profile = load_profile(str(_write_profile(tmp_path)))
    matched = map_document(profile, "reports/隆基绿能_601012/2025年度报告.md")
    assert matched is not None
    assert matched["columns"]["entity"] == "隆基绿能"
    assert matched["columns"]["entity_code"] == "601012"
    assert matched["columns"]["period"] == "2025"
    assert matched["columns"]["category"] == "annual_report"
    assert matched["source_level"] == "A"
    assert matched["columns"]["_title"] == "隆基绿能2025年年度报告"


def test_unknown_directory_is_not_mapped(tmp_path):
    profile = load_profile(str(_write_profile(tmp_path)))
    assert map_document(profile, "unrelated/foo.md") is None


def test_media_rule_has_no_entity_but_keeps_category(tmp_path):
    profile = load_profile(str(_write_profile(tmp_path)))
    matched = map_document(profile, "media/证券时报_某新闻.html")
    assert matched is not None
    assert matched["columns"]["entity"] == ""
    assert matched["columns"]["category"] == "media"
    assert matched["source_level"] == "B"
