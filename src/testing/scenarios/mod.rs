//! The fault-injection matrix `T1`–`T12` (SPEC §5.3) and regression scenarios
//! for the spec issues, written once and run by both test layers.

pub mod atomicity;
pub mod basics;
pub mod concurrent;
pub mod cross_tier;
pub mod divergence;
pub mod duplicates;
pub mod folders;
pub mod history;
pub mod incremental;
pub mod mounts;
pub mod quarantine;
pub mod rescue;
pub mod routing;
pub mod scale;
pub mod support;
pub mod transfer;
pub mod writeback;

/// Expands to one test per scenario, each in a world made by `$world`.
#[macro_export]
macro_rules! scenario_tests {
    ($world:expr) => {
        $crate::scenario_tests!(@each $world,
            basics::push_compact_and_clone,
            basics::a_second_client_fetches_and_continues,
            basics::large_binaries_are_chunked_and_survive_compaction,
            writeback::t1a_delayed_writeback,
            writeback::t1b_child_before_parent,
            quarantine::t2a_lost_upload,
            quarantine::t2b_gc_spares_unfolded_pushes,
            quarantine::t2c_quarantined_closure,
            mounts::t3a_mount_guards,
            mounts::t3b_stale_listing,
            mounts::t3c_clock_checks,
            duplicates::t4a_identical_duplicate,
            duplicates::t4b_truncated_duplicate,
            duplicates::t4c_corrupt_duplicate,
            duplicates::t4f_debris_without_a_good_copy,
            duplicates::t4d_lock_contention,
            duplicates::t4e_compaction_after_push,
            folders::t4g_racing_first_pushes_share_folders,
            folders::t4h_a_split_folder_is_refused_until_merged,
            divergence::t5b_merge_resolves_before_compaction,
            concurrent::t6a_concurrent_compactions,
            concurrent::t6d_fork_merges_against_the_common_ancestor,
            concurrent::t6b_handover,
            concurrent::t6b_takeover_from_a_dead_compactor,
            concurrent::t6c_lagging_listing,
            concurrent::t6c_heartbeat_outlasts_the_lease,
            rescue::t7a_push_after_quarantine,
            rescue::t7b_rescue_from_quarantine,
            rescue::a3_gc_keeps_needed_quarantine,
            routing::t8a_edits_to_a_large_binary,
            routing::t8a_routing,
            routing::t8a_merge_only_and_tagged_blobs,
            routing::t8a_ceiling_overrides_attributes,
            routing::t8a_invalid_chunking_is_refused,
            routing::t8b_deltas_within_one_push,
            routing::t8b_deltas_after_compaction,
            atomicity::t9a_stale_lease_under_atomic,
            atomicity::t9b_atomic_collision,
            history::t10_resurrected_files,
            history::t10b_superseded_metadata_is_not_downloaded,
            history::a1_conflicts_survive_later_pushes,
            history::a2_retried_pushes_get_new_names,
            cross_tier::t11_cross_tier,
            scale::t12a_geometric_bound,
            scale::t12c_corrupt_ranged_read,
            scale::t12d_single_lock_fetch,
            scale::t12e_ranged_read_past_a_damaged_duplicate,
            transfer::d1_pushes_send_only_new_data,
            transfer::d1_data_of_a_discarded_push_is_rescued,
            transfer::d2_fetch_after_compaction_reads_only_what_is_new,
            transfer::d3_head_follows_the_first_branch,
            transfer::d4_stuck_compaction_is_explained,
            transfer::d5_packs_keep_history_ahead_of_blobs,
            transfer::d6_scattered_reads_become_one_download,
            incremental::d9_incremental_compaction_skips_untouched_packs,
            incremental::d9_hostile_fast_forward_rewind_falls_back_to_full_prune,
            incremental::d9_annotated_tag_replacement_quarantines_old_tag,
            incremental::d9_hostile_unreferenced_broken_object_in_incoming_pack,
            incremental::d9_incremental_rollup_preserves_delta_hints_across_packs,
            incremental::d9_restore_rescues_text_and_chunks_without_reading_untouched_packs,
            incremental::d9_incremental_straddling_index_layer_after_fork,
        );

        #[test]
        fn t5a_any_arrival_order() {
            $crate::testing::scenarios::divergence::t5a_any_arrival_order($world);
        }

        #[test]
        fn t5c_conflict_names_never_change() {
            $crate::testing::scenarios::divergence::t5c_conflict_names_never_change($world);
        }
    };
    (@each $world:expr, $($module:ident :: $name:ident,)*) => {
        $(
            #[test]
            fn $name() {
                $crate::testing::scenarios::$module::$name(($world)());
            }
        )*
    };
}

#[cfg(test)]
mod library {
    use crate::testing::harness::World;

    crate::scenario_tests!(World::new);
}
