---
"@betteroffice/agents": minor
---

Opt into live DOCX sessions with `createOfficeMcpServer`’s `editors` option and write deduplication with `_meta["betteroffice/requestId"]`. Document IDs are connection-specific by default. The optional `runOfficeAgent` loop detects repeated reads, supports cancellation and checks uncertain writes.
