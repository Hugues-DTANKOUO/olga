use super::*;
use crate::model::HintKind;
use crate::structure::visual_lines::VisualLine;

/// The hints of a primitive that open and close sections, in order.
pub(super) fn section_marks_of(prim: &Primitive) -> impl Iterator<Item = &HintKind> {
    prim.hints
        .iter()
        .map(|hint| &hint.kind)
        .filter(|kind| matches!(kind, HintKind::SectionStart { .. } | HintKind::SectionEnd))
}

impl Assembler {
    pub(super) fn section_marks<'a>(
        line: &VisualLine,
        primitives: &'a [Primitive],
    ) -> Vec<&'a HintKind> {
        line.spans
            .iter()
            .filter_map(|span| primitives.get(span.prim_index))
            .flat_map(section_marks_of)
            .collect()
    }

    /// Open the sections that start with a content. Returns the marks that
    /// apply after it.
    pub(super) fn enter_sections<'a, 'm>(
        &mut self,
        marks: &'a [&'m HintKind],
        page: u32,
    ) -> &'a [&'m HintKind] {
        let starts = marks
            .iter()
            .take_while(|mark| matches!(mark, HintKind::SectionStart { .. }))
            .count();
        let (before, after) = marks.split_at(starts);
        self.apply_section_marks(before, page);
        after
    }

    pub(super) fn apply_section_marks(&mut self, marks: &[&HintKind], page: u32) {
        if marks.is_empty() {
            return;
        }
        self.flush_text_acc();
        self.close_tables();
        self.close_list();
        for mark in marks {
            if let HintKind::SectionStart { title } = mark {
                self.open_section(self.infer_section_level(), title.clone(), page);
            } else if self.section_stack.is_empty() {
                self.warnings.push(Warning {
                    kind: WarningKind::UnexpectedStructure,
                    message: "SectionEnd without matching SectionStart".to_string(),
                    page: Some(page),
                });
            } else {
                self.close_top_section();
            }
        }
    }

    pub(super) fn open_section(&mut self, level: u8, title: Option<String>, page: u32) {
        while self.section_stack.last().is_some_and(|s| s.level >= level) {
            self.close_top_section();
        }

        self.section_stack.push(OpenSection {
            level,
            title,
            children: Vec::new(),
            start_page: page,
            bbox: None,
        });
    }

    pub(super) fn close_top_section(&mut self) {
        let section = match self.section_stack.pop() {
            Some(s) => s,
            None => return,
        };

        let bbox = section
            .bbox
            .or_else(|| self.merged_bbox_opt(&section.children))
            .unwrap_or(BoundingBox::new(0.0, 0.0, 1.0, 1.0));

        let max_page = section
            .children
            .iter()
            .map(|c| c.source_pages.end)
            .max()
            .unwrap_or(section.start_page + 1);

        let mut node = DocumentNode::new(
            NodeKind::Section {
                level: section.level,
            },
            bbox,
            1.0,
            StructureSource::HintAssembled,
            section.start_page..max_page,
        );
        node.children = section.children;

        if let Some(title) = &section.title
            && !title.is_empty()
        {
            node.metadata.insert("title".to_string(), title.clone());
        }

        self.emit_node(node);
    }

    pub(super) fn infer_section_level(&self) -> u8 {
        (self.section_stack.len() as u8).saturating_add(1)
    }
}
