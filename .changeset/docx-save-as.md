---
'@betteroffice/docx-react': minor
'@betteroffice/xlsx-react': minor
'@betteroffice/pptx-react': minor
'@betteroffice/docx-i18n': patch
'@betteroffice/xlsx-i18n': patch
'@betteroffice/pptx-i18n': patch
---

All three editors support an optional `onSaveAsRequest` action and shortcut. Returning `{ fileName }` from it or `onSaveRequest` updates the title and confirms the save. Spreadsheets and presentations also support `onOpen`.
