# Courier Migration Strategy

Courier stores user data under the runtime data directory named `.courier`.
The SQLite database file is `courier.db`.

## Rules

- Migrations must be additive by default: create tables, add nullable columns, or add columns with safe defaults.
- Runtime initialization must tolerate existing databases by checking schema shape with `PRAGMA table_info` before issuing `ALTER TABLE`.
- Destructive data rewrites must be split into explicit backup, rewrite, and verification phases.
- Release builds must ship the migration notes and release manifest next to the binary.
- A future installer must not delete `.courier` during uninstall unless the user explicitly requests data removal.

## Current Schema

- `001_init.sql`: base accounts, mailboxes, messages, attachments, identities, labels, tasks, and operation queue.
- `002_search.sql`: FTS5 `trigram` full-text search table (`message_search_fts`) and mailbox-scoped query support (paired with `< 3`-character `LIKE` fallback in storage/search).
- Runtime compatibility gates currently add missing `accounts.enabled`, `accounts.oauth_client_id`, `mailboxes.sync_state`, `attachments.content_id`, `attachments.inline`, `tasks.retry_count`, and `tasks.last_error` columns for older databases, and automatically detect/rebuild legacy non-`trigram` `message_search_fts` tables via the `message_search_fts.trigram_rebuild` step inside a transaction.
- `Storage::initialize_with_report` is the executable migration runner used by the app runtime. It applies SQL migrations, runs compatibility gates, and returns the migration names plus any ad-hoc compatibility columns added during startup.

## Upgrade Checklist

1. Back up `courier.db` before any non-additive migration.
2. Run all SQL migrations in lexical order.
3. Run compatibility gates for columns introduced during active development.
4. Recount mailbox/thread derived counters after mailbox membership changes.
5. Leave raw `.eml` and attachment blobs untouched unless their database rows were successfully migrated.

## Release Smoke

CI now runs `packaging/verify-release-smoke.ps1` before staging release metadata.
The automated smoke verifies that release metadata exists, the release manifest and app config schema values match workspace metadata, installer metadata is present, `packaging/build-installers.ps1` is staged as the installer builder entrypoint, `packaging/generate-icons.ps1` is staged as the raster icon generation entrypoint, release artifacts no longer use pending installer placeholders, uninstall policy preserves `.courier`, and these notes still name the executable migration runner plus the shipped SQL migrations.

Manual runtime smoke is still required for installer candidates:

1. Start the release binary against an existing `.courier/courier.db`.
2. Confirm startup logs include the `storage migration runner completed` entry.
3. Confirm the migration report lists `001_init.sql`, `002_search.sql`, and any compatibility columns added for that database.
4. Open a message with attachments and verify existing attachment rows still load even when `content_id` and `inline` were added by compatibility gates.

## Installer Builder Entry Point

`packaging/generate-icons.ps1` converts `packaging/icons/courier.svg` into the raster assets declared in `packaging/courier.app.toml`: `courier.png`, `courier.ico`, and, on macOS, `courier.icns`. It uses ImageMagick or `rsvg-convert` for PNG rendering, ImageMagick for ICO assembly, and macOS `iconutil` for ICNS assembly.

`packaging/build-installers.ps1` is the platform-specific builder entry point for release candidates. It consumes `packaging/release-manifest.json`, `packaging/installers/courier.installers.toml`, the release binary under `target/release`, and the icon assets declared in `packaging/courier.app.toml`.

- Windows builds call WiX (`wix build`) to produce the MSI named by the release manifest.
- macOS builds stage `Courier.app` and call `hdiutil create` to produce the DMG.
- Linux builds stage an AppDir and call `appimagetool`, `dpkg-deb --build`, and `rpmbuild -bb` when those tools are available.

The builder intentionally fails when a required platform tool or icon asset is missing, so release CI can distinguish incomplete packaging prerequisites from successful installer production.
