---
"@betteroffice/docx": patch
"@betteroffice/docx-native": patch
"@betteroffice/rust-crates": patch
---

Session saves respect locked controls, preserve cell whitespace, headers, footers and revision attributes, and reject ambiguous revision changes. Exact row heights account for table margins and cell padding, and Rust callers must set `TableBlock.cell_margin_bottom` to `None` when unspecified.
