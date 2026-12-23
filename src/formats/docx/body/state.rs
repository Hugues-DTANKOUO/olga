use std::collections::{BTreeMap, HashSet};

use crate::error::Warning;

use super::super::namespaces::Namespaces;
use super::super::numbering::ListCounters;
use super::super::types::{ParagraphContext, RunContext};
use super::math::MathText;
use super::tables::{FlatteningSummary, TableStack};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeadingLevelOrigin {
    OutlineLevel,
    StyleNameHeuristic,
}

#[derive(Debug, Clone)]
pub(super) struct FlattenedTableContext {
    pub(super) table_id: u32,
    pub(super) row: u32,
    pub(super) col: u32,
    pub(super) depth: u32,
}

#[derive(Debug, Clone)]
pub(super) struct MediaAmbiguitySummary {
    pub(super) page: u32,
    pub(super) location: String,
    pub(super) occurrence_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScopedIssueKind {
    MissingMedia,
    UnresolvedRelationship,
    UnresolvedNumbering,
    UnresolvedStyle,
    HeadingStyleHeuristic,
    MissingReferenceId,
    InternalRelationshipNotSurfaced,
    TrackedDeletionSkipped,
    TrackedInsertionAccepted,
    UnsupportedOlePlaceholder,
    VerticalMergeWithoutRestart,
    VerticalMergeColspanMismatch,
    NoteParagraphMissingStoryId,
    NoteMediaMissingStoryId,
}

#[derive(Debug, Clone)]
pub(super) struct ScopedIssueSummary {
    pub(super) page: u32,
    pub(super) location: String,
    pub(super) issue_kind: ScopedIssueKind,
    pub(super) occurrence_count: u32,
}

pub(super) struct DocxWarningContext<'a> {
    pub(super) warnings: &'a mut Vec<Warning>,
    pub(super) current_page: u32,
    pub(super) scoped_issue_summaries: &'a mut BTreeMap<String, ScopedIssueSummary>,
    pub(super) warning_dedup_keys: &'a mut HashSet<String>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct WarningScopeRef<'a> {
    pub(super) key: &'a str,
    pub(super) location: &'a str,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct CellFinalizeWarningScope<'a> {
    pub(super) warning: WarningScopeRef<'a>,
    pub(super) summary: WarningScopeRef<'a>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct DrawingContext {
    pub(super) alt_text: Option<String>,
    pub(super) hyperlink_url: Option<String>,
    /// Whether a picture of the drawing was emitted.
    pub(super) has_image: bool,
}

/// Position in one flow of paragraphs.
///
/// A text box holds paragraphs of its own inside a run of another paragraph,
/// so each box gets a flow and the one around it resumes afterwards.
#[derive(Default)]
pub(super) struct Flow {
    pub(super) para: Option<ParagraphContext>,
    pub(super) run: Option<RunContext>,
    pub(super) math: Option<MathText>,
    pub(super) hyperlink_url: Option<String>,
    pub(super) drawing: Option<DrawingContext>,
    pub(super) in_rpr: bool,
    pub(super) in_ppr: bool,
    pub(super) in_trpr: bool,
    pub(super) in_tcpr: bool,
    pub(super) in_t: bool,
}

#[derive(Default)]
pub(super) struct BodyParserState {
    pub(super) namespaces: Namespaces,
    /// Open elements of a subtree whose content is not part of the document.
    pub(super) skip_depth: u32,
    /// For each open `mc:AlternateContent`, whether a branch was taken.
    pub(super) alternates: Vec<bool>,
    pub(super) flow: Flow,
    pub(super) outer_flows: Vec<Flow>,
    pub(super) table_stack: TableStack,
    pub(super) list_counters: ListCounters,
    pub(super) current_story_id: Option<String>,
    pub(super) rendered_page_breaks: u32,
    pub(super) warning_dedup_keys: HashSet<String>,
    pub(super) flattening_summaries: BTreeMap<(u32, u32, u32), FlatteningSummary>,
    pub(super) media_ambiguity_summaries: BTreeMap<String, MediaAmbiguitySummary>,
    pub(super) scoped_issue_summaries: BTreeMap<String, ScopedIssueSummary>,
}

impl BodyParserState {
    pub(super) fn in_textbox(&self) -> bool {
        !self.outer_flows.is_empty()
    }
}
