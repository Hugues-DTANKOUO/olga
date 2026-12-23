//! Compact builder for hand-written PDFs.
#![allow(dead_code)]

/// Object 1 is always the catalog, object 2 the page tree root and object 3
/// a Helvetica font every page can use as `/F1`.
#[derive(Default)]
pub struct Pdf {
    objects: Vec<Vec<u8>>,
    pages: Vec<usize>,
    catalog: String,
    tree: String,
    trailer: String,
}

impl Pdf {
    pub fn new() -> Self {
        Self {
            objects: vec![
                Vec::new(),
                Vec::new(),
                b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                    .to_vec(),
            ],
            ..Self::default()
        }
    }

    /// Extra entries for the catalog, the page tree root and the trailer.
    pub fn catalog(mut self, entries: &str) -> Self {
        self.catalog.push_str(entries);
        self
    }

    pub fn tree(mut self, entries: &str) -> Self {
        self.tree.push_str(entries);
        self
    }

    pub fn trailer(mut self, entries: &str) -> Self {
        self.trailer.push_str(entries);
        self
    }

    /// Number the next object will get.
    pub fn next(&self) -> usize {
        self.objects.len() + 1
    }

    pub fn object(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.objects.push(body.into());
        self
    }

    pub fn stream(self, dict: &str, data: &str) -> Self {
        let body = format!(
            "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
            data.len()
        );
        self.object(body)
    }

    /// List an existing object among the children of the page tree root.
    pub fn kid(mut self, object: usize) -> Self {
        self.pages.push(object);
        self
    }

    /// A page with extra dictionary `entries` (a /MediaBox is added when
    /// neither the page nor the tree gives one).
    pub fn page(self, entries: &str, content: &str) -> Self {
        let content_id = self.next();
        let mut pdf = self.stream("", content);
        let media_box = if entries.contains("/MediaBox") || pdf.tree.contains("/MediaBox") {
            ""
        } else {
            "/MediaBox [0 0 612 792]"
        };
        let resources = if entries.contains("/Resources") {
            ""
        } else {
            "/Resources << /Font << /F1 3 0 R >> >>"
        };
        pdf.pages.push(pdf.next());
        pdf.object(format!(
            "<< /Type /Page /Parent 2 0 R {media_box} {resources} /Contents {content_id} 0 R {entries} >>"
        ))
    }

    pub fn build(mut self) -> Vec<u8> {
        let kids: String = self.pages.iter().map(|id| format!("{id} 0 R ")).collect();
        self.objects[0] = format!("<< /Type /Catalog /Pages 2 0 R {} >>", self.catalog).into();
        self.objects[1] = format!(
            "<< /Type /Pages /Kids [{kids}] /Count {} {} >>",
            self.pages.len(),
            self.tree
        )
        .into();

        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in self.objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n", index + 1).into_bytes());
            out.extend(body);
            out.extend(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).into_bytes());
        for offset in &offsets {
            out.extend(format!("{offset:010} 00000 n \n").into_bytes());
        }
        out.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R {} >>\nstartxref\n{xref}\n%%EOF\n",
                offsets.len() + 1,
                self.trailer
            )
            .into_bytes(),
        );
        out
    }
}

/// `text` drawn in 12 pt Helvetica at `(x, y)`.
pub fn text_at(x: f32, y: f32, text: &str) -> String {
    format!("BT /F1 12 Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET\n")
}
