---
"@betteroffice/rust-crates": minor
"@betteroffice/xlsx": minor
---

Hosts can opt into `restructure_collaborative` and `edit_charts_coordinated` with client-side `drainForRestructure`, using `collaboration_epoch` and `apply_epoch_update_v1` to isolate updates across restarts. Rust hosts can persist sheet, chart frame, table and defined name keys with a baseline and rollback checkpoint.
