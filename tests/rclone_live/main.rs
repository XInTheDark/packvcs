//! Layer 3 (SPEC §5.1): the real `rclone`, on its local and `crypt` backends and,
//! when `PACKVCS_TEST_GDRIVE_REMOTE` is set, on a real Google Drive.
//!
//! ```bash
//! cargo test --test rclone_live -- --ignored
//! ```

mod drive;
mod drive_folders;
mod local;
mod machine;
