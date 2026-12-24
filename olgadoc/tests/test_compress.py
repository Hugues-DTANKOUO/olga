"""Tests for :func:`olgadoc.compress_pdf`."""

from __future__ import annotations

from pathlib import Path

import olgadoc
import pytest


def test_the_text_survives_compression(pdf_path: Path, tmp_path: Path) -> None:
    """The compressed document is smaller and reads the same."""
    data = pdf_path.read_bytes()
    compressed, report = olgadoc.compress_pdf(data)
    assert len(compressed) == report["compressed_size"] < report["original_size"]
    assert report["original_size"] == len(data)
    assert report["target_met"] is None
    assert report["unchanged"] is None

    path = tmp_path / "compressed.pdf"
    path.write_bytes(compressed)
    before, after = (olgadoc.Document.open(str(p)) for p in (pdf_path, path))
    assert after.page_count == before.page_count == report["pages"]
    assert after.text() == before.text()


def test_compressing_again_changes_nothing(pdf_path: Path) -> None:
    """A compact document comes back as it is."""
    once, _ = olgadoc.compress_pdf(pdf_path.read_bytes(), level="lossless")
    twice, report = olgadoc.compress_pdf(once, level="lossless", target_size=10)
    assert twice == once
    assert report["unchanged"] == "already_compact"
    assert report["target_met"] is False


def test_the_result_does_not_depend_on_threads(pdf_path: Path) -> None:
    """The number of threads changes the time taken and nothing else."""
    data = pdf_path.read_bytes()
    assert olgadoc.compress_pdf(data) == olgadoc.compress_pdf(data, threads=4)


def test_errors_are_olga_errors(pdf_path: Path) -> None:
    """Wrong input raises the exception of the package."""
    with pytest.raises(olgadoc.OlgaError, match="Not a PDF"):
        olgadoc.compress_pdf(b"hello")
    with pytest.raises(olgadoc.OlgaError, match="unknown level"):
        olgadoc.compress_pdf(pdf_path.read_bytes(), level="tiny")  # type: ignore[arg-type]
    with pytest.raises(olgadoc.OlgaError, match="at least 1"):
        olgadoc.compress_pdf(pdf_path.read_bytes(), threads=0)
