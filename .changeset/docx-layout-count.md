---
"@betteroffice/docx": patch
---

Adds native Rust `Document::page_count` and `Document::render_png_with_page_count` for callers that need pagination without probing individual pages. Existing rendering calls remain available.
