//! DOCX numbering: list definitions, and the numbers they give to paragraphs.

use std::collections::{HashMap, HashSet};
use std::io::Cursor;

use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

use crate::error::{Warning, WarningKind};
use crate::formats::package::decode_xml;
use crate::formats::xml_utils::{attr, local_name};

use super::rels::read_zip_entry_opt;
use super::types::DocxPackageIssueCounts;

/// Word lists have nine levels, `w:ilvl` 0 to 8.
const LEVELS: usize = 9;

type Levels = [Option<ListLevel>; LEVELS];

#[derive(Debug, Clone, Copy)]
struct ListLevel {
    is_ordered: bool,
    start: i32,
    /// Whether a paragraph of a higher level starts this one over.
    restarts: bool,
}

impl Default for ListLevel {
    fn default() -> Self {
        Self {
            is_ordered: true,
            start: 1,
            restarts: true,
        }
    }
}

/// A `w:num`: the list instance paragraphs refer to.
#[derive(Debug, Clone)]
struct ListInstance {
    group: u32,
    /// Instances of one abstract definition count together.
    sequence: usize,
    levels: Levels,
    /// Levels this instance starts over, with their first number.
    start_overrides: Vec<(usize, i32)>,
}

/// The list definitions of a document, by `w:numId`.
#[derive(Debug, Default)]
pub(crate) struct Numbering {
    instances: HashMap<String, ListInstance>,
}

impl Numbering {
    fn level(&self, num_id: &str, level: u8) -> Option<(&ListInstance, ListLevel)> {
        let instance = self.instances.get(num_id)?;
        let level = (*instance.levels.get(usize::from(level))?)?;
        Some((instance, level))
    }
}

/// The place of a paragraph in a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ListPosition {
    pub depth: u8,
    pub is_ordered: bool,
    pub group: u32,
    pub number: Option<i32>,
}

/// Counts list paragraphs as they are read.
#[derive(Debug, Default)]
pub(crate) struct ListCounters {
    last_numbers: HashMap<usize, [Option<i32>; LEVELS]>,
    started: HashSet<u32>,
}

impl ListCounters {
    /// Number the next paragraph of a list, `None` when it has no definition.
    pub(crate) fn advance(
        &mut self,
        numbering: &Numbering,
        num_id: &str,
        depth: u8,
    ) -> Option<ListPosition> {
        let (instance, level) = numbering.level(num_id, depth)?;
        let last = self.last_numbers.entry(instance.sequence).or_default();
        if self.started.insert(instance.group) {
            for &(level, _) in &instance.start_overrides {
                last[level] = None;
            }
        }

        let index = usize::from(depth);
        let number = match last[index] {
            Some(number) => number.saturating_add(1),
            None => instance
                .start_overrides
                .iter()
                .find(|(level, _)| *level == index)
                .map_or(level.start, |&(_, start)| start),
        };
        last[index] = Some(number);
        for (deeper, last) in last.iter_mut().enumerate().skip(index + 1) {
            if instance.levels[deeper].is_none_or(|level| level.restarts) {
                *last = None;
            }
        }

        Some(ListPosition {
            depth,
            is_ordered: level.is_ordered,
            group: instance.group,
            number: level.is_ordered.then_some(number),
        })
    }
}

/// `w:abstractNum`: the definition instances share.
#[derive(Default)]
struct AbstractList {
    id: String,
    levels: Levels,
    /// The style this definition implements.
    style: Option<String>,
    /// The style that holds the levels, when this definition has none.
    borrowed_style: Option<String>,
}

#[derive(Default)]
struct ListReference {
    id: String,
    abstract_id: Option<String>,
    levels: Levels,
    start_overrides: Vec<(usize, i32)>,
}

pub(crate) fn parse_numbering(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    path: &str,
    warnings: &mut Vec<Warning>,
    package_issue_counts: &mut DocxPackageIssueCounts,
) -> Numbering {
    let Some(xml) = read_zip_entry_opt(archive, path) else {
        return Numbering::default();
    };
    let definitions = match read_definitions(&decode_xml(&xml)) {
        (definitions, None) => definitions,
        (definitions, Some(error)) => {
            package_issue_counts.malformed_auxiliary_xml_files += 1;
            warnings.push(Warning {
                kind: WarningKind::MalformedContent,
                message: format!("XML parse error in numbering.xml: {error}"),
                page: None,
            });
            definitions
        }
    };
    definitions.resolve(warnings, package_issue_counts)
}

#[derive(Default)]
struct Definitions {
    lists: Vec<AbstractList>,
    references: Vec<ListReference>,
}

fn read_definitions(xml: &str) -> (Definitions, Option<quick_xml::Error>) {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut definitions = Definitions::default();
    let mut in_reference = false;
    let mut level_index: Option<usize> = None;
    let mut level = ListLevel::default();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match local_name(e.name()) {
                "abstractNum" => {
                    in_reference = false;
                    definitions.lists.push(AbstractList {
                        id: attr(&e, "abstractNumId").unwrap_or_default(),
                        ..Default::default()
                    });
                }
                "num" => {
                    in_reference = true;
                    definitions.references.push(ListReference {
                        id: attr(&e, "numId").unwrap_or_default(),
                        ..Default::default()
                    });
                }
                "lvl" | "lvlOverride" => {
                    level_index = attr(&e, "ilvl")
                        .and_then(|index| index.parse().ok())
                        .filter(|index| *index < LEVELS);
                    level = ListLevel::default();
                }
                "numFmt" => {
                    level.is_ordered = !matches!(val(&e).as_str(), "bullet" | "none");
                }
                "start" => level.start = val(&e).parse().unwrap_or(level.start),
                "lvlRestart" => level.restarts = val(&e) != "0",
                "startOverride" => {
                    if let (Some(reference), Some(index), Ok(start)) = (
                        definitions.references.last_mut(),
                        level_index,
                        val(&e).parse(),
                    ) {
                        reference.start_overrides.push((index, start));
                    }
                }
                "abstractNumId" if in_reference => {
                    if let Some(reference) = definitions.references.last_mut() {
                        reference.abstract_id = Some(val(&e));
                    }
                }
                "styleLink" => {
                    if let Some(list) = definitions.lists.last_mut() {
                        list.style = Some(val(&e));
                    }
                }
                "numStyleLink" => {
                    if let Some(list) = definitions.lists.last_mut() {
                        list.borrowed_style = Some(val(&e));
                    }
                }
                _ => {}
            },
            Ok(Event::End(e)) if local_name(e.name()) == "lvl" => {
                let levels = if in_reference {
                    definitions.references.last_mut().map(|r| &mut r.levels)
                } else {
                    definitions.lists.last_mut().map(|l| &mut l.levels)
                };
                if let (Some(levels), Some(index)) = (levels, level_index) {
                    levels[index] = Some(level);
                }
            }
            Ok(Event::Eof) => return (definitions, None),
            Err(error) => return (definitions, Some(error)),
            _ => {}
        }
    }
}

fn val(e: &BytesStart<'_>) -> String {
    attr(e, "val").unwrap_or_default()
}

impl Definitions {
    fn resolve(
        self,
        warnings: &mut Vec<Warning>,
        package_issue_counts: &mut DocxPackageIssueCounts,
    ) -> Numbering {
        let by_id: HashMap<&str, usize> = self
            .lists
            .iter()
            .enumerate()
            .map(|(index, list)| (list.id.as_str(), index))
            .collect();
        let by_style: HashMap<&str, usize> = self
            .lists
            .iter()
            .enumerate()
            .filter_map(|(index, list)| Some((list.style.as_deref()?, index)))
            .collect();

        let mut numbering = Numbering::default();
        for (reference, group) in self.references.iter().zip(0..) {
            let Some(abstract_id) = reference.abstract_id.as_deref() else {
                continue;
            };
            let Some(&index) = by_id.get(abstract_id) else {
                package_issue_counts.broken_numbering_defs += 1;
                warnings.push(Warning {
                    kind: WarningKind::PartialExtraction,
                    message: format!(
                        "Numbering definition '{}' references missing abstract numbering '{}'",
                        reference.id, abstract_id
                    ),
                    page: None,
                });
                continue;
            };
            let sequence = self.lists[index]
                .borrowed_style
                .as_deref()
                .and_then(|style| by_style.get(style).copied())
                .unwrap_or(index);
            let mut levels = self.lists[sequence].levels;
            for (level, replacement) in levels.iter_mut().zip(reference.levels) {
                *level = replacement.or(*level);
            }
            numbering.instances.insert(
                reference.id.clone(),
                ListInstance {
                    group,
                    sequence,
                    levels,
                    start_overrides: reference.start_overrides.clone(),
                },
            );
        }
        numbering
    }
}
