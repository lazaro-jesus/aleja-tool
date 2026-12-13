# Graph Report - lazaro-jesus-upgraded-robot  (2026-12-13)

## Corpus Check
- cluster-only mode — file stats not available

## Summary
- 6566 nodes · 18670 edges · 215 communities (199 shown, 16 thin omitted)
- Extraction: 90% EXTRACTED · 10% INFERRED · 0% AMBIGUOUS · INFERRED: 1800 edges (avg confidence: 0.84)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `268ec2ce`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- Community 0
- Community 1
- Community 2
- Community 3
- Community 4
- Community 5
- Community 6
- Community 7
- Community 8
- Community 9
- Community 10
- Community 11
- Community 12
- Community 13
- Community 14
- Community 15
- Community 16
- Community 17
- Community 18
- Community 19
- Community 20
- Community 21
- Community 22
- Community 23
- Community 24
- Community 25
- Community 26
- Community 27
- Community 28
- Community 29
- Community 30
- Community 31
- Community 32
- Community 33
- Community 34
- Community 35
- Community 36
- Community 37
- Community 38
- Community 39
- Community 40
- Community 41
- Community 42
- Community 43
- Community 44
- Community 45
- Community 46
- Community 47
- Community 48
- Community 49
- Community 50
- Community 51
- Community 52
- Community 53
- Community 54
- Community 55
- Community 56
- Community 57
- Community 58
- Community 59
- Community 60
- Community 61
- Community 62
- Community 63
- Community 64
- Community 65
- Community 66
- Community 67
- Community 68
- Community 69
- Community 70
- Community 71
- Community 72
- Community 73
- Community 74
- Community 75
- Community 76
- Community 77
- Community 78
- Community 79
- Community 80
- Community 81
- Community 82
- Community 83
- Community 84
- Community 85
- Community 86
- Community 87
- Community 88
- Community 89
- Community 90
- Community 91
- Community 92
- Community 93
- Community 94
- Community 95
- Community 96
- Community 97
- Community 98
- Community 99
- Community 100
- Community 101
- Community 102
- Community 103
- Community 104
- Community 105
- Community 106
- Community 107
- Community 108
- Community 109
- Community 110
- Community 111
- Community 112
- Community 113
- Community 114
- Community 115
- Community 116
- Community 117
- Community 118
- Community 119
- Community 120
- Community 121
- Community 122
- Community 123
- Community 124
- Community 125
- Community 126
- Community 127
- Community 128
- Community 129
- Community 130
- Community 131
- Community 132
- Community 133
- Community 134
- Community 135
- Community 136
- Community 137
- Community 138
- Community 139
- Community 140
- Community 141
- Community 142
- Community 143
- Community 144
- Community 145
- Community 146
- Community 147
- Community 148
- Community 149
- Community 150
- Community 151
- Community 152
- Community 153
- Community 154
- Community 155
- Community 156
- Community 157
- Community 158
- Community 159
- Community 160
- Community 161
- Community 162
- Community 163
- Community 164
- Community 165
- Community 166
- Community 167
- Community 168
- Community 169
- Community 170
- Community 171
- Community 172
- Community 173
- Community 174
- Community 175
- Community 176
- Community 177
- Community 178
- Community 179
- Community 180
- Community 181
- Community 182
- Community 183
- Community 184
- Community 185
- Community 186
- Community 187
- Community 188
- Community 189
- Community 190
- Community 191
- Community 192
- Community 193
- Community 194
- Community 195
- Community 196
- Community 197
- Community 198
- Community 199
- Community 200
- Community 201
- Community 202
- Community 203
- Community 204
- Community 205
- Community 206
- Community 207
- Community 208
- Community 209
- Community 211

## God Nodes (most connected - your core abstractions)
1. `ChannelError` - 738 edges
2. `GuiApp` - 208 edges
3. `UsbDevice` - 144 edges
4. `MiAssistantError` - 128 edges
5. `DaSession` - 113 edges
6. `JobEvent` - 104 edges
7. `send_line()` - 101 edges
8. `OdinSession` - 97 edges
9. `GptTable` - 81 edges
10. `DeviceMode` - 72 edges

## Surprising Connections (you probably didn't know these)
- `SharedStream` --implements--> `Read`  [INFERRED]
  src/samsung/odin/tests.rs → src/mtk/seccfg_chain.rs
- `bundled_dir_checks_real_files_are_present()` --calls--> `verify_present()`  [INFERRED]
  src/adb/assets.rs → src/core/assets.rs
- `read_adb_info_root_check_reports_not_detected_without_warning()` --calls--> `read_adb_info()`  [INFERRED]
  src/device_info/tests.rs → src/adb/device_info.rs
- `combine_download_neither_fails_with_both_reasons()` --calls--> `combine_download_info()`  [INFERRED]
  src/device_info/tests.rs → src/device_info/samsung.rs
- `combine_neither_fails_with_both_reasons()` --calls--> `combine_samsung_info()`  [INFERRED]
  src/device_info/tests.rs → src/device_info/samsung.rs

## Import Cycles
- 1-file cycle: `src/gui/app.rs -> src/gui/app.rs`
- 1-file cycle: `src/gui/panels_edl_firehose.rs -> src/gui/panels_edl_firehose.rs`
- 1-file cycle: `src/samsung/odin/mod.rs -> src/samsung/odin/mod.rs`
- 1-file cycle: `src/navigation.rs -> src/navigation.rs`
- 1-file cycle: `src/xiaomi/bootloader.rs -> src/xiaomi/bootloader.rs`
- 1-file cycle: `src/xiaomi/mod.rs -> src/xiaomi/mod.rs`
- 1-file cycle: `src/qualcomm/loaders.rs -> src/qualcomm/loaders.rs`
- 1-file cycle: `src/gui/stepper.rs -> src/gui/stepper.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_apk_manager.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_spd.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_xiaomi.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_iphone.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_tested_devices.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/models_column.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_device_apps.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_adb.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_mtk.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_miassistant.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_edl.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_samsung.rs -> src/gui/app.rs`

## Communities (215 total, 16 thin omitted)

### Community 0 - "Community 0"
Cohesion: 0.06
Nodes (100): DEFAULT_LIST_NAME, parse_u32(), GuiApp, panel_button_enabled(), row_button(), show_adb_reboot(), ApkManagerState, draw_icon_placeholder() (+92 more)

### Community 1 - "Community 1"
Cohesion: 0.03
Nodes (71): flush_global_file_log(), adb_fastboot_section_holds_its_panels(), all_panels(), destination_distribution_matches_panels(), destination_labels_are_unique(), destination_matches_the_destination_listing_each_panel(), destinations_cover_every_panel_once(), go_to_destination_opens_the_entry_panel() (+63 more)

### Community 2 - "Community 2"
Cohesion: 0.03
Nodes (65): BromSession, chip_details(), chip_details_knows_mt6765(), chip_name(), chip_name_knows_mt6765(), ChipDetails, ChipInfo, CMD_GET_BROM_VER (+57 more)

### Community 3 - "Community 3"
Cohesion: 0.06
Nodes (82): DoneGuard, JobEvent, AtManualReply, DeviceApps, Done, FrpAtPhase, MtkPartitions, PitPartitionsBegin (+74 more)

### Community 4 - "Community 4"
Cohesion: 0.04
Nodes (17): ChannelError, Auth, Cancelled, Transfer, Usb, serial_err(), FakeInfoSession, StubShell (+9 more)

### Community 5 - "Community 5"
Cohesion: 0.06
Nodes (89): adaptive_icon_resolves_to_foreground_png(), adaptive_icon_without_foreground_returns_none(), adaptive_icon_xml_falls_back(), ANDROID_NS, build_adaptive_xml(), build_arsc(), build_manifest(), build_string_pool() (+81 more)

### Community 6 - "Community 6"
Cohesion: 0.06
Nodes (66): block_len(), block_math_offsets_lengths_and_total(), block_offset(), cancel_error(), classify_final_message(), classify_final_message_cases(), clse(), DEFAULT_SIDELOAD_CHUNK_SIZE (+58 more)

### Community 7 - "Community 7"
Cohesion: 0.06
Nodes (52): read_adb_info(), find_device_info(), format_table(), list_devices(), UsbDevice, read_at_info(), read_edl_info(), read_fastboot_info() (+44 more)

### Community 8 - "Community 8"
Cohesion: 0.05
Nodes (77): BACKUP_SIDECAR_RESERVE, BACKUP_STREAM_CHUNK, civil_from_days(), HashingWriter, load_seccfg_backup(), LoadedSeccfgBackup, malicious_partition_name_is_rejected_before_any_write(), query_free_space() (+69 more)

### Community 9 - "Community 9"
Cohesion: 0.03
Nodes (79): BACKUP_WHOLE_READ_LIMIT, be_u16(), be_u32(), be_u64(), bounds_enforce_known_total_and_never_truncate(), bounds_refuse_unknown_total_for_raw_writes(), build_stage2_setup(), check_bounds_against_total() (+71 more)

### Community 10 - "Community 10"
Cohesion: 0.06
Nodes (10): check_flash_bounds(), FlashProgressTracker, odin_loke_error_name(), ODIN_OPEN_RETRY_DELAY, OdinResponse, OdinSession, .MAX_SLICE_SIZE, read_lz4_header() (+2 more)

### Community 11 - "Community 11"
Cohesion: 0.03
Nodes (74): chip_id_requires_command_mode(), chip_id_v2_reads_hw_id(), chip_id_v3_parses_msm_oem_and_model(), ChipId, dump_memory_32bit_reads_table_and_regions_then_resets(), hello_handshake_detects_firehose_greeting_and_pushes_back(), hello_handshake_parses_hello_and_replies_hello_resp(), hello_handshake_rejects_unknown_mode() (+66 more)

### Community 12 - "Community 12"
Cohesion: 0.05
Nodes (62): detect_mode(), DeviceIdentity, edl_by_pid_is_edl(), fastboot_is_fastboot(), generic_composite_mtp_adb_is_adb(), has_interface(), has_interface_matches_exact_triple(), identity() (+54 more)

### Community 13 - "Community 13"
Cohesion: 0.03
Nodes (74): pack_read_write_params_matches_mtkclient_layout(), sla_challenge_from_dev_fw_info(), sla_challenge_is_bytes_4_to_20_of_dev_fw_info(), SLA_CHALLENGE_LEN, SLA_CHALLENGE_OFFSET, SLA_SIGNATURE_LEN, ufs_flash_info_uses_lu0_as_total(), XF_ACK_SINGLE_PACKET_DACODE (+66 more)

### Community 14 - "Community 14"
Cohesion: 0.07
Nodes (63): aes256_cbc_decrypt_sw(), aes256_cbc_encrypt_sw(), build_changes_lock_and_rehashes(), build_rejects_hw_without_session(), build_seccfg_bytes(), build_seccfg_bytes_with_session(), HwCrypt, locate_seccfg() (+55 more)

### Community 15 - "Community 15"
Cohesion: 0.06
Nodes (48): aes_decrypt(), aes_decrypt_rejects_bad_padding(), aes_encrypt(), AES_IV, AES_KEY, aes_roundtrip_with_validation_key(), block_with_padding(), check_roms_accepts_missing_md5_in_pkg_rom() (+40 more)

### Community 16 - "Community 16"
Cohesion: 0.05
Nodes (58): CRITICAL_PARTITION_NAMES, FRP_PARTITION_NAME, is_critical_partition_name(), is_critical_partition_name_matches_known_criticals(), is_userdata_name(), is_userdata_name_accepts_both_spellings(), MISC_PARTITION_NAME, PRELOADER_PARTITION_NAME (+50 more)

### Community 17 - "Community 17"
Cohesion: 0.08
Nodes (57): parse_u64(), PortAppearance, selected_device_in_modes(), backup_partition_for_erase(), erase_partition_with_spot_check(), finish_chain(), launch_mtk_erase_job(), launch_mtk_erase_modes_job() (+49 more)

### Community 18 - "Community 18"
Cohesion: 0.08
Nodes (61): adb_read_info(), ask(), device_apps_list(), edl_console_backup_line(), edl_erase_named(), edl_program_partition(), edl_ramdump(), edl_read_gpt() (+53 more)

### Community 19 - "Community 19"
Cohesion: 0.09
Nodes (46): finish_nand_erase(), flash_firmware_slots(), flash_firmware_slots_with_plans(), flash_one_firmware_file(), flash_planned_entry(), flash_tar_data(), with_partial_write_note(), firmware_kind_of() (+38 more)

### Community 20 - "Community 20"
Cohesion: 0.07
Nodes (48): ask_flash_erase_confirmation(), clear_yes_on_reentry(), clear_yes_when_job_done(), default_state_points_at_cache_and_recovery_log(), FlashEraseRequest, MiAssistantState, rom_erase_line(), rom_erase_line_marks_unverified_erase() (+40 more)

### Community 21 - "Community 21"
Cohesion: 0.05
Nodes (47): blob_of(), dram_id_reverses_each_u32(), dram_match_keys(), DramType, Lpddr3, Lpddr4x, Unknown, EMI_BLOADER_INFO (+39 more)

### Community 22 - "Community 22"
Cohesion: 0.08
Nodes (52): GptPartition, GptTable, resolve_partition(), PmtTable, console_backup_seccfg(), erase_backup_plan(), erase_backup_plan_userdata_is_optional(), EraseBackupPlan (+44 more)

### Community 23 - "Community 23"
Cohesion: 0.05
Nodes (51): parse_gpt_lenient(), BACKUP_ENV_LOCK, backup_plan_reads_small_partitions_whole_and_streams_large_ones(), backup_plan_skips_userdata_at_any_size(), check_readback(), critical_edl_check_also_covers_the_shared_list(), critical_edl_check_is_case_and_space_insensitive(), critical_edl_check_rejects_non_critical_names() (+43 more)

### Community 24 - "Community 24"
Cohesion: 0.05
Nodes (33): kill_server(), accept_cnxn(), accept_cnxn_validates_command_and_maxdata(), ADB_CMD_ATTEMPTS, adb_cmd_response_data(), adb_cmd_response_data_accumulates_multi_packet_replies(), ADB_MAX_DATA, ADB_VERSION (+25 more)

### Community 25 - "Community 25"
Cohesion: 0.06
Nodes (52): entry_32(), entry_58(), entry_60(), parse_entries(), parse_entry(), parse_ok(), parse_pmt(), parses_32_bit_entries() (+44 more)

### Community 26 - "Community 26"
Cohesion: 0.05
Nodes (52): add_decoded_len(), EraseUserdataOutcome, FlashProgressCallback, LZ4_PASSTHROUGH_BLOCK_MAX_SIZE, MAX_ZERO_OVERWRITE_BYTES, ODIN_CMD_CLOSE, ODIN_CMD_PIT, ODIN_CMD_SESSION (+44 more)

### Community 27 - "Community 27"
Cohesion: 0.10
Nodes (7): le_u32(), le_u64(), pack_read_write_params(), xflash_error_description(), xflash_header(), XFlashSession, XFlashUfsInfo

### Community 28 - "Community 28"
Cohesion: 0.11
Nodes (52): inspect_firmware_file(), planned_session_total_bytes_with_plans(), map_plan_to_pit(), verify_tar_md5(), CountingReader, effective_len_strips_samsung_trailer_with_long_name(), effective_len_strips_trailer_only_for_md5_files(), flash_report_display_lists_flashed_skipped_and_failure() (+44 more)

### Community 29 - "Community 29"
Cohesion: 0.07
Nodes (49): JobOutcome, Cancelled, Error, Ok, Unknown, show_mtk_da(), show_mtk_procedures(), APK_FILTERS (+41 more)

### Community 30 - "Community 30"
Cohesion: 0.04
Nodes (55): JobOutput, AdbReboot, .ALL, ApkManager, EdlErase, EdlGpt, EdlProgram, EdlRawprogram (+47 more)

### Community 31 - "Community 31"
Cohesion: 0.08
Nodes (49): build_seccfg_v3_bytes_with_hw(), build_seccfg_v3_bytes_with_session(), build_seccfg_v3_bytes_with_transport(), check_sej_len(), detect_inner_algorithm(), encrypt_inner(), encrypt_inner_with_hw(), encrypt_inner_with_transport() (+41 more)

### Community 32 - "Community 32"
Cohesion: 0.06
Nodes (46): adb_exe_name(), AdbLocation, AdbSource, Bundled, Installed, check_install_output(), check_install_output_failure_wins_over_success(), check_install_output_rejects_without_success() (+38 more)

### Community 33 - "Community 33"
Cohesion: 0.05
Nodes (48): select_partition_packet(), select_partition_packet_layout_matches_spd_dump(), select_partition_packet_rejects_bad_names(), BSL_CMD_CHANGE_BAUD, BSL_CMD_CONNECT, BSL_CMD_DISABLE_TRANSCODE, BSL_CMD_END_DATA, BSL_CMD_ERASE_FLASH (+40 more)

### Community 34 - "Community 34"
Cohesion: 0.07
Nodes (42): com_port(), DEFAULT_PORT_WAIT_TIMEOUT, PORT_WAIT_POLL_INTERVAL, Serial, Usb, wait_for(), wait_for_cancel_returns_none(), wait_for_finds_item_on_later_scan() (+34 more)

### Community 35 - "Community 35"
Cohesion: 0.05
Nodes (52): ChainMsg, AuthAccepted, BromVersionFailed, ChipInfoFailed, Da2BootFailed, Da2Running, DaaOff, DaAutoSelected (+44 more)

### Community 36 - "Community 36"
Cohesion: 0.08
Nodes (37): bad_entry_magic_is_rejected(), bad_header_magic_is_rejected(), da1_is_region_1_even_when_entry_region_index_is_0(), DA_ENTRY_MAGIC, DA_ENTRY_SIZE_LEGACY, DA_ENTRY_SIZE_XFLASH, da_file_kind_uses_file_id_for_v6(), DA_FILE_MAGIC (+29 more)

### Community 37 - "Community 37"
Cohesion: 0.06
Nodes (50): build_lock_from_verified_or_custom_is_invalid_transition(), build_lock_unlock_roundtrips(), build_rejects_hw_without_session(), build_same_state_is_noop(), build_seccfg_v3_bytes(), detect_inner_algorithm_with_hw(), detect_inner_algorithm_with_transport(), detect_seccfg_format() (+42 more)

### Community 38 - "Community 38"
Cohesion: 0.10
Nodes (31): ack_packet(), active_session_with_chained(), before_packet_errors_when_chained_tables_run_out(), before_packet_is_a_noop_when_disabled(), before_packet_sends_the_signed_table_when_tables_provided(), chained_table_is_sent_after_53_frames(), demote_disables_vip_without_sending_tables(), load_accepts_a_single_final_chained_table() (+23 more)

### Community 39 - "Community 39"
Cohesion: 0.07
Nodes (36): FASTBOOT_RECONNECT_TIMEOUT, attr(), base(), bat_command_part(), bat_parses_the_xiaomi_example(), bat_rejects_unknown_commands_and_variable_fastboot(), bat_skips_serial_args_and_hardcoded_serials(), decode_xml_entities() (+28 more)

### Community 40 - "Community 40"
Cohesion: 0.12
Nodes (36): AdbCommand, AdbConnection, Confirm, FakeAdb, FakeFail, Cancelled, Protocol, Transfer (+28 more)

### Community 41 - "Community 41"
Cohesion: 0.12
Nodes (39): clear_cancel(), chunked(), data_reply(), dnt2(), DNT2_HEADER_LEN, fail_reply(), FakeSyncChannel, is_dir_mode() (+31 more)

### Community 42 - "Community 42"
Cohesion: 0.07
Nodes (27): Brand, .ALL, Android, brand_badge(), BRAND_BUTTON_SIZE, brand_colors_are_distinct(), brand_image_rect(), brand_image_rect_stays_inside_the_button() (+19 more)

### Community 43 - "Community 43"
Cohesion: 0.10
Nodes (37): alias_allows_target_adjacent_to_critical_partition(), alias_allows_target_overlapping_noncritical_partition(), alias_ignores_zero_block_critical_partition(), alias_rejects_missing_target(), alias_rejects_missing_userdata(), alias_rejects_target_range_overlapping_critical_partition(), alias_rejects_userdata_as_its_own_target(), alias_rejects_zero_block_count_target() (+29 more)

### Community 44 - "Community 44"
Cohesion: 0.04
Nodes (45): Panel, AdbReboot, ApkManager, DeviceApps, EdlErase, EdlGpt, EdlProgram, EdlRawprogram (+37 more)

### Community 45 - "Community 45"
Cohesion: 0.07
Nodes (30): DownloadInfo, is_loke_reply(), parse_download_info(), probe_download_info(), le_u32(), put_pit_ascii(), put_u32_le(), serialize_pit() (+22 more)

### Community 46 - "Community 46"
Cohesion: 0.12
Nodes (44): announce_session_total_sent_once_not_per_partition(), announce_session_total_zero_is_noop(), begin_with_transport_dvif_split_across_reads(), begin_with_transport_handshake_proto2(), begin_with_transport_handshake_retries_empty_first_read(), begin_with_transport_keeps_dvif_info(), begin_with_transport_without_dvif_reply_opens_normally(), dump_pit_160b_bytes() (+36 more)

### Community 47 - "Community 47"
Cohesion: 0.12
Nodes (14): cancel_requested(), sleep_or_cancel(), check_handshake_deadline(), check_handshake_not_cancelled(), deadline_check_fails_only_after_the_timeout(), handshake_no_answer_error(), HANDSHAKE_NO_ANSWER_HINT, handshake_timeout_error() (+6 more)

### Community 48 - "Community 48"
Cohesion: 0.07
Nodes (36): adb_connect_hint(), adb_hint_for_cli_launch_failure_checks_bundled_files(), adb_hint_for_missing_cli_device_checks_authorization(), adb_hint_none_for_other_errors(), adb_interface_absent_when_empty(), adb_interface_absent_without_adb(), ADB_INTERFACE_CLASS, adb_interface_found_in_composite() (+28 more)

### Community 49 - "Community 49"
Cohesion: 0.10
Nodes (8): ExclusivePortGuard, ExclusivePortRegistry, FakeOdinTransport, FakeTransportControls, OdinSessionSlot, session_with_controls(), session_with_exclusive_port(), session_with_replies()

### Community 50 - "Community 50"
Cohesion: 0.13
Nodes (25): backup_partition_to_file(), backup_partition_to_sparse_file(), BackupError, AlreadyExists, Channel, InsufficientDiskSpace, InvalidBackup, InvalidPartition (+17 more)

### Community 51 - "Community 51"
Cohesion: 0.10
Nodes (34): EXT_LOAD_ADDRESS, EXT_LOAD_ADDRESS_LOW_MEM, EXT_POINTER_TABLE_MAGIC, extension_from_binary_rejects_unpatched(), EXTLOADER_V5_FILE, EXTLOADER_V6_FILE, has_pointer_table(), le_u32() (+26 more)

### Community 52 - "Community 52"
Cohesion: 0.13
Nodes (6): escape_xml_attr(), FirehoseSession, Partition, PartitionChunkReader<'a>, read_raw_sectors_rejects_zero_sector_size(), wrap_xml()

### Community 53 - "Community 53"
Cohesion: 0.09
Nodes (21): dump_memory_to_dir(), dump_memory_to_dir_writes_one_file_per_region(), mem_debug64_packet(), packet(), region64_entry(), end_of_image_error(), execute_methods_require_command_mode(), parse_debug_region32() (+13 more)

### Community 54 - "Community 54"
Cohesion: 0.14
Nodes (37): build_sahara_packet(), build_sahara_packet_encodes_cmd_length_and_payload(), done_resp_packet(), dump_memory_64bit_reads_table_and_regions_then_resets(), dump_memory_rejects_unsafe_filename(), dump_memory_rejects_wrong_mem_debug_length(), dump_memory_requires_memory_debug_mode(), end_of_image_auth_statuses_report_signature_rejection() (+29 more)

### Community 55 - "Community 55"
Cohesion: 0.09
Nodes (29): NotFound, fastboot_erase(), fastboot_erase_and_set_active_validate_without_spawning(), fastboot_flash(), fastboot_flash_validates_without_spawning(), fastboot_getvar(), fastboot_oem(), fastboot_oem_device_info() (+21 more)

### Community 56 - "Community 56"
Cohesion: 0.08
Nodes (36): brom_pid_scores_highest_and_sets_brom_mode(), BromSerialCandidate, candidate_from(), da_baud_failed_error(), da_baud_failed_error_reports_revert_and_resync(), DA_CHANGE_BAUD_COMMAND, DA_CHANGE_BAUD_REPLY_TIMEOUT, DA_CHANGE_BAUD_RESYNC_ATTEMPTS (+28 more)

### Community 57 - "Community 57"
Cohesion: 0.09
Nodes (8): BulkChannel, NotFound, Protocol, WrongMode, DEFAULT_FALLBACK_PAIRS, find_first_device_info(), is_phone_device(), open_with_retry()

### Community 58 - "Community 58"
Cohesion: 0.07
Nodes (26): SECCFG_PARTITION_NAME, build_seccfg_bytes_with_transport(), SECCFG_READ_LEN, SeccfgLockState, Locked, Unlocked, SeccfgWriteReport, SECCFG_V3_READ_LEN (+18 more)

### Community 59 - "Community 59"
Cohesion: 0.09
Nodes (32): CliDevice, CliDeviceState, Offline, Other, Unauthorized, cli_device(), connecting_device_is_seen_and_maps_to_offline_skip_reason(), diagnose_after_flash() (+24 more)

### Community 60 - "Community 60"
Cohesion: 0.07
Nodes (10): Device, DEFAULT_TIMEOUT, BromProto, BromTransport, FakeEchoBrom, bulk_pair(), find_bulk_interface(), rusb_err() (+2 more)

### Community 61 - "Community 61"
Cohesion: 0.11
Nodes (33): pull(), app_apk_paths(), app_apk_paths_rejects_invalid_package_and_empty_output(), backup_app(), backup_plan(), backup_plan_keeps_remote_names_in_the_dest_dir(), backup_plan_skips_paths_without_a_file_name(), BackupFile (+25 more)

### Community 62 - "Community 62"
Cohesion: 0.07
Nodes (9): BromMode, Brom, Preloader, BulkChannel, find_first_device_info(), MtkChannel, Nusb, Rusb (+1 more)

### Community 63 - "Community 63"
Cohesion: 0.14
Nodes (7): find_spreadtrum_download_info(), SpdSession, SpdError, Checksum, Timeout, Unsupported, SpdReply

### Community 64 - "Community 64"
Cohesion: 0.12
Nodes (29): catalog_merge_keeps_the_newer_duplicate(), catalog_merges_manual_records_with_embedded_devices(), default_store_path(), embedded_a505g_record_uses_the_stable_frp_method_id(), EMBEDDED_CATALOG, embedded_catalog_contains_the_tested_galaxy_a50(), is_newer_than(), load() (+21 more)

### Community 65 - "Community 65"
Cohesion: 0.13
Nodes (33): check_no_duplicate_basenames(), entry_basename(), is_safe_entry_name(), load_adds_default_list_to_old_store_without_touching_the_file(), load_corrupt_file_warns_and_keeps_the_file(), load_from(), load_missing_file_is_empty_without_warning(), load_newer_version_warns_and_returns_only_all() (+25 more)

### Community 66 - "Community 66"
Cohesion: 0.10
Nodes (32): ABC_SHA256, ASSET_FILES, asset_path(), classify_default_path(), classify_default_path_found_and_missing(), default_da_path(), default_da_path_is_the_mtk_da_v5(), default_da_status() (+24 more)

### Community 67 - "Community 67"
Cohesion: 0.07
Nodes (12): EDL_WRITE_CHUNK, EDL_WRITE_TIMEOUT, ZLP_DRAIN_TIMEOUT, EdlChannel, EdlTransport, FakeEdlTransport, u16_le(), u16_le_reads_little_endian_at_any_offset() (+4 more)

### Community 68 - "Community 68"
Cohesion: 0.06
Nodes (26): HACC_ACFG, HACC_ACON, HACC_ACON2, HACC_ACONK, HACC_AES_128, HACC_AES_BK2C, HACC_AES_CBC, HACC_AES_CHG_BO_OFF (+18 more)

### Community 69 - "Community 69"
Cohesion: 0.19
Nodes (6): parse_hw_info_xml(), parse_packet_length(), xml_document(), xml_escape(), xml_tag_text(), XmlSession

### Community 70 - "Community 70"
Cohesion: 0.08
Nodes (27): run_tar_flash(), TarFlashLang, English, Spanish, TarFlashMsg, Cancelled, CancelledTail, EraseLine (+19 more)

### Community 71 - "Community 71"
Cohesion: 0.07
Nodes (26): adb_enabled_clears_the_waiting_banner(), apply_frp_at_phase(), bypass_ok_marks_bypass_done_and_clears_the_waiting_banner(), FRP_AT_ADB_ENABLED, FRP_AT_ADB_FOUND, FRP_AT_BYPASS_OK, FRP_AT_SESSION_LOST, FRP_AT_WAITING_FOR_ADB (+18 more)

### Community 72 - "Community 72"
Cohesion: 0.11
Nodes (22): mtk_read_seccfg(), mtk_write_seccfg(), SeccfgBackupMeta, SecCfgFormat, Unknown, V3, V4, CurrentSeccfg (+14 more)

### Community 73 - "Community 73"
Cohesion: 0.26
Nodes (28): ack_packet(), ack_with_payload_size(), configure_omits_ack_raw_attribute_by_default(), configure_sends_ack_raw_attribute_when_set(), greeting_packet(), nak_packet(), patch_sends_patch_xml(), peek_is_forbidden_while_vip_is_active() (+20 more)

### Community 74 - "Community 74"
Cohesion: 0.13
Nodes (30): fdl2_flags(), fdl2_flags_finds_all_four_markers(), Fdl2Flags, fdl_addresses_matches_product_case_insensitively(), fdl_addresses_returns_none_when_product_or_file_missing(), fdl_addresses_sc9863a_from_stock_pac(), fdl_addresses_uses_first_block_of_fdl_and_fdl2(), find() (+22 more)

### Community 75 - "Community 75"
Cohesion: 0.10
Nodes (22): ambiguous_needle_is_refused(), apply_patches(), apply_replaces_a_unique_needle_and_verifies(), decode_hex(), decode_hex_accepts_both_cases_and_rejects_bad_input(), dry_run_reports_without_writing(), find_needle(), hex_map_builds_a_set_from_the_json_shape() (+14 more)

### Community 76 - "Community 76"
Cohesion: 0.09
Nodes (27): parse_iphonesubinfo_parcel(), at_value(), has_same_software_version(), is_at_error_or_notification(), parse_devconinfo(), at_value_discards_modem_errors_and_async_status_lines(), at_value_parses_new_at_commands(), at_value_parses_plain_and_prefixed_lines() (+19 more)

### Community 77 - "Community 77"
Cohesion: 0.11
Nodes (13): MemStream, serial_read_exact_accumulates_partial_reads(), serial_read_exact_short_read_on_eof(), serial_read_exact_short_read_on_timeout(), serial_read_packet_accumulates_beyond_64_bytes(), serial_read_packet_accumulates_dvif_sized_reply(), serial_read_packet_empty_on_timeout(), serial_read_packet_returns_what_arrived() (+5 more)

### Community 78 - "Community 78"
Cohesion: 0.11
Nodes (24): apple_status_is_missing_driver_off_windows(), dfu_send_command(), dfu_send_file(), dfu_send_file_rejects_missing_file_before_invoking(), enter_recovery(), enter_recovery_args(), enter_recovery_args_omits_empty_udid(), find_installed_tool() (+16 more)

### Community 79 - "Community 79"
Cohesion: 0.09
Nodes (7): io_err(), ClosedSerialStream, DropFlagStream, PortStream, SerialStream, SerialTransport, T

### Community 80 - "Community 80"
Cohesion: 0.07
Nodes (29): XF_HEADER_SIZE, XF_MAGIC, XF_MAX_PACKET, XF_MAX_PARTITION_NAME, XF_TYPE_MESSAGE, XF_TYPE_PROTOCOL_FLOW, check_within_known_total(), parse_ok_size() (+21 more)

### Community 81 - "Community 81"
Cohesion: 0.13
Nodes (25): format_empty_reply_marks_no_bytes(), format_error_reply_shows_fail_and_raw_reply(), format_manual_outcome(), format_ok_reply_shows_status_and_raw_reply(), normalize_accepts_bare_at(), normalize_adds_at_prefix_when_missing(), normalize_command(), normalize_does_not_panic_on_multibyte_input() (+17 more)

### Community 82 - "Community 82"
Cohesion: 0.13
Nodes (28): CRYPTEX_LOG_MARGIN_MIB, cryptex_override_confirmed(), cryptex_real_size_parses_from_log(), CRYPTEX_SUGGEST_OFFSET_MIB, IPSW_MANIFEST, ipsw_sha1(), ipsw_test_dir(), ipsw_zip_bytes() (+20 more)

### Community 83 - "Community 83"
Cohesion: 0.15
Nodes (29): A52_PATCH0_XML, A52_RAWPROGRAM1_XML, ack_packet(), check_image_filename(), flash_rawprogram_set(), flash_rawprogram_set_a52_with_fake_transport(), flash_rawprogram_set_needs_confirmation_and_files(), flash_rawprogram_set_rejects_oversized_image() (+21 more)

### Community 84 - "Community 84"
Cohesion: 0.09
Nodes (12): parse_hex_after(), parse_pnp_device_id(), parse_pnp_device_id_lowercase_and_composite(), parse_pnp_device_id_rejects_invalid(), parse_pnp_device_id_samsung(), PnpId, pwstr_to_string(), read_wpd_info_for_usb_device() (+4 more)

### Community 85 - "Community 85"
Cohesion: 0.12
Nodes (26): CRC32_TABLE, gpt_bytes_with_one_partition(), GPT_ENTRY_NAME_OFFSET, GPT_ENTRY_NAME_UNITS, GPT_HEADER_SIZE, GPT_MAX_ENTRY_SIZE, GPT_MAX_PARTITIONS, GPT_SECTOR_SIZES (+18 more)

### Community 86 - "Community 86"
Cohesion: 0.12
Nodes (17): SeccfgAlgo, Hw, HwV3, HwV4, Sha, Sw, decrypt_inner(), decrypt_inner_with_hw() (+9 more)

### Community 87 - "Community 87"
Cohesion: 0.18
Nodes (27): ERASE_IO_CHUNK, FDL_CHUNK_SIZE, parse_partition_table(), parse_partition_table_ignores_bytes_after_0x48(), parse_partition_table_reads_names_and_sizes(), PARTITION_ENTRY_SIZE, PARTITION_NAME_UNITS, PartitionInfo (+19 more)

### Community 88 - "Community 88"
Cohesion: 0.11
Nodes (14): FDL_DEFAULT_BAUD, is_spreadtrum_device(), is_spreadtrum_download_mode(), HDLC_FLAG, MAX_FRAME_SIZE, SPD_BULK_IN_ADDRESS, SPD_BULK_OUT_ADDRESS, SPD_DEFAULT_TIMEOUT (+6 more)

### Community 89 - "Community 89"
Cohesion: 0.20
Nodes (21): CLSID_PORTABLE_DEVICE, CLSID_PORTABLE_DEVICE_KEY_COLLECTION, CLSID_PORTABLE_DEVICE_MANAGER, CLSID_PORTABLE_DEVICE_VALUES, IID_PORTABLE_DEVICE, IID_PORTABLE_DEVICE_KEY_COLLECTION, IID_PORTABLE_DEVICE_MANAGER, IID_PORTABLE_DEVICE_VALUES (+13 more)

### Community 90 - "Community 90"
Cohesion: 0.10
Nodes (14): DaExtError, AckFailed, BinaryMissing, BinaryTooShort, BinaryUnreadable, Channel, InvalidContainer, PatchOutOfBounds (+6 more)

### Community 91 - "Community 91"
Cohesion: 0.12
Nodes (24): csc_carrier(), detect_root(), fill_adb_info(), november_2026_patch_verdict(), parse_getprop(), patch_date_at_least(), prop(), adb_getprop_full() (+16 more)

### Community 93 - "Community 93"
Cohesion: 0.16
Nodes (26): partition_capacity(), parse_pit(), save_pit_backup_to(), a505g_pit_bytes(), a505g_pit_parses_55_entries(), fake_exclusive_session_with_controls(), is_userdata_partition_matches_usrdata_alias(), parse_partition_selection_a505g_numbers() (+18 more)

### Community 94 - "Community 94"
Cohesion: 0.16
Nodes (24): decompress_lz4_frame(), parse_lz4_frame_header(), encode_lz4_frame(), encode_lz4_frame_with_block_size(), frame_with_lying_content_size(), lz4_content_size_over_max_bytes_errors(), lz4_decoded_over_max_bytes_without_content_size_errors(), lz4_lying_content_size_larger_errors() (+16 more)

### Community 95 - "Community 95"
Cohesion: 0.14
Nodes (14): add_entry_dedups_by_canonical_path(), add_entry_rejects_bad_extension_and_duplicates(), add_folder_adds_apks_recursively_with_counts(), add_folder_rejects_missing_dir_and_list(), add_list_rejects_empty_and_duplicate_names(), ApkList, ApkManagerStore, dedup_key() (+6 more)

### Community 96 - "Community 96"
Cohesion: 0.19
Nodes (23): crc32_ieee(), crc32_update(), chunks_cover_all_blocks_with_the_right_types(), crc32_chunk_parses_and_expand_verifies_it(), crc32_chunk_with_wrong_value_fails_expand(), expand_reproduces_raw_fill_and_zeros(), expand_sparse_to_writer(), header_parses_and_raw_size_is_blocks_times_block_size() (+15 more)

### Community 97 - "Community 97"
Cohesion: 0.10
Nodes (16): ANDROID_14_SDK, ANDROID_15_SDK, CHROME_MAIN_ACTIVITY, FRP14_MAX_ATTEMPTS_PER_DAY, FRP14_NOTES, Frp14AdbReport, Frp14FlagCheck, Frp14Version (+8 more)

### Community 98 - "Community 98"
Cohesion: 0.08
Nodes (21): MTP_CONTAINER_COMMAND, MTP_CONTAINER_DATA, MTP_CONTAINER_RESPONSE, MTP_FORMAT_ASSOCIATION, MTP_FORMAT_UNDEFINED, MTP_OP_CLOSE_SESSION, MTP_OP_DELETE_OBJECT, MTP_OP_GET_DEVICE_INFO (+13 more)

### Community 99 - "Community 99"
Cohesion: 0.20
Nodes (24): general_section_has_platform_project_and_storage(), generate_scatter(), header_notes_project_equals_platform(), is_preloader_entry_name(), name_is_lowercased_and_file_name_falls_back_to_img(), pit_is_ufs(), preloader_entry_name_matches_basename(), preloader_goes_first_and_shifts_the_rest() (+16 more)

### Community 100 - "Community 100"
Cohesion: 0.14
Nodes (22): download(), EMBEDDED_FILES, embedded_ready(), ensure_libimobiledevice_core(), ensure_mtk_assets(), ensure_platform_tools(), ensure_qualcomm_loaders(), extract() (+14 more)

### Community 101 - "Community 101"
Cohesion: 0.11
Nodes (21): GptError, BadEntrySize, BadHeaderSize, EntriesOutOfRange, EntryArrayOverflow, GptChecksumMismatch, InvalidSectorSize, NoEntries (+13 more)

### Community 102 - "Community 102"
Cohesion: 0.17
Nodes (17): run_gui(), apply_fluent_chrome(), apply_fluent_light(), apply_github_dark(), apply_theme(), apply_theme_switches_visuals_without_residue(), card_fill_color(), card_fill_is_one_step_above_panel_fill() (+9 more)

### Community 103 - "Community 103"
Cohesion: 0.09
Nodes (14): InnerFields, SeccfgV3Attr, Custom, Default, Lock, MpDefault, Unknown, Unlock (+6 more)

### Community 104 - "Community 104"
Cohesion: 0.12
Nodes (20): adb_fastboot_section_combines_both_protocols(), console_action_count_is_60(), frp_at_action_is_just_frp(), general_holds_devices_info_and_watch(), iphone_holds_info_recovery_restore_and_dfu(), mtk_holds_partition_manager_and_seccfg(), no_console_action_is_in_two_sections(), samsung_holds_mtp_odin_and_frp() (+12 more)

### Community 105 - "Community 105"
Cohesion: 0.11
Nodes (8): Frp14Guide, Frp14Step, Frp14StepStatus, Done, Failed, Pending, Skipped, talkback_chrome_steps()

### Community 106 - "Community 106"
Cohesion: 0.13
Nodes (21): is_lz4_frame(), le_u32_at(), le_u64_at(), lz4_compressed_slices(), LZ4_DECODE_BUFFER_SIZE, lz4_frame_info(), LZ4_FRAME_MAGIC, LZ4_FRAME_MIN_HEADER_LEN (+13 more)

### Community 107 - "Community 107"
Cohesion: 0.09
Nodes (13): SeccfgLock, Custom, Default, Lock, MpDefault, Unknown, Unlock, Verified (+5 more)

### Community 108 - "Community 108"
Cohesion: 0.09
Nodes (23): SeccfgMsg, BackupAbortedFormatNotDetected, BackupAddressNotFound, BackupFailed, BackupReadV3Failed, BackupReadV4Failed, BackupSaved, BackupUnknownFormat (+15 more)

### Community 109 - "Community 109"
Cohesion: 0.17
Nodes (17): check_hr(), client_info(), ComPtr, PortableDeviceValues, ComGuard, create_instance(), format_guid(), format_hresult() (+9 more)

### Community 110 - "Community 110"
Cohesion: 0.13
Nodes (10): AppSettings, COUNTER, SETTINGS_FILE_NAME, settings_missing_or_corrupt_fall_back_to_dark(), settings_path(), settings_round_trip(), test_path(), Theme (+2 more)

### Community 111 - "Community 111"
Cohesion: 0.10
Nodes (7): MD5_TRAILER_LEN, md5_trailer_len(), md5_trailer_span(), verify_tar_md5_with_progress(), CountingReader<R>, md5_trailer_len_detects_32_hex_chars(), md5_trailer_len_detects_samsung_trailer()

### Community 112 - "Community 112"
Cohesion: 0.15
Nodes (17): civil_from_days(), civil_from_days_known_dates(), FILE_LOG, format_timestamp(), global_log_tail(), LOG_TAIL, LOG_TAIL_CAP, clog! (+9 more)

### Community 113 - "Community 113"
Cohesion: 0.10
Nodes (16): DeviceMode, Adb, Brom, DownloadMode, Edl, Fastboot, Hid, IphoneDfu (+8 more)

### Community 114 - "Community 114"
Cohesion: 0.19
Nodes (19): destinations_without_a_catalog_list_nothing(), embedded_catalogs_parse_and_cover_samsung_and_xiaomi(), empty_models_note(), ModelKind, Mtk, Tested, ModelRow, models_for_destination() (+11 more)

### Community 115 - "Community 115"
Cohesion: 0.22
Nodes (19): amds_warning(), extended_warning(), iphone_header(), iphone_warning(), show_iphone_dfu(), show_iphone_info(), show_iphone_recovery(), extended_ready() (+11 more)

### Community 116 - "Community 116"
Cohesion: 0.18
Nodes (15): pick_mtk_catalog_device(), catalog_hw_codes_are_valid_and_cataloged_da_is_known(), EMBEDDED_CATALOG, embedded_catalog_parses_with_all_devices(), embedded_devices(), find_by_hw_code(), find_by_model_code(), lab_devices_have_no_invented_wipe_set() (+7 more)

### Community 117 - "Community 117"
Cohesion: 0.11
Nodes (20): BCB_COMMAND, BCB_COMMAND_LEN, BCB_COMMAND_OFFSET, BCB_LEN, BCB_RECOVERY, BCB_RECOVERY_LEN, BCB_RECOVERY_OFFSET, BCB_RESERVED_LEN (+12 more)

### Community 118 - "Community 118"
Cohesion: 0.17
Nodes (10): build_seccfg_bytes_with_hw(), HwCryptOps, HwError, BadLength, Extension, Sej, Channel, SessionHwCryptOps (+2 more)

### Community 119 - "Community 119"
Cohesion: 0.21
Nodes (18): EdlBackupInfo, erase_fails_verification_when_not_zero(), erase_rejects_critical_partition(), erase_writes_backup_and_spot_checks_zero(), find_partition_errors_when_label_missing(), find_partition_finds_label_and_is_case_insensitive(), patch_rejects_zero_size_and_overflow(), peek_reads_memory_with_ack_data_ack() (+10 more)

### Community 120 - "Community 120"
Cohesion: 0.17
Nodes (19): resolve_present(), verify_present(), asset_dirs(), base_and_extended_tables_have_no_duplicates(), BASE_DLLS, base_files(), bundled_dir(), CORE_TOOLS (+11 more)

### Community 121 - "Community 121"
Cohesion: 0.11
Nodes (11): MethodVisitor, renaming_the_label_keeps_the_procedure_identity(), TestMethod, AdbReadInfo, AdbTest, Frp14TalkbackChrome, OdinDumpPit, OdinEraseUserdata (+3 more)

### Community 122 - "Community 122"
Cohesion: 0.20
Nodes (17): FastbootCli, anti_rollback(), anti_rollback_parses_plain_decimal(), anti_rollback_parses_with_prefix_and_hex(), anti_rollback_returns_none_for_garbage(), device_info(), device_info_accepts_numeric_bool_values(), device_info_ignores_unknown_lines_and_empty_input() (+9 more)

### Community 123 - "Community 123"
Cohesion: 0.13
Nodes (19): dfu_query(), dfu_entry_steps(), dfu_steps_differ_by_home_button_and_mention_black_screen(), DfuQuery, irecovery_args(), irecovery_args_for_each_command(), IrecoveryCommand, Mode (+11 more)

### Community 124 - "Community 124"
Cohesion: 0.13
Nodes (17): GptPartition, PmtPartition, PmtReadFailed, SendAuthFailed, TargetConfigFailed, XFlashShutdownFailed, ChainOut, MtkTableKind (+9 more)

### Community 125 - "Community 125"
Cohesion: 0.12
Nodes (19): runs-on, steps, jobs, build, test, name, on, pull_request (+11 more)

### Community 126 - "Community 126"
Cohesion: 0.17
Nodes (12): DeviceApp, AppFilter, All, System, ThirdParty, DeviceAppsState, launch_backup_job(), launch_list_job() (+4 more)

### Community 127 - "Community 127"
Cohesion: 0.18
Nodes (18): ask_or_cancel(), console_backup_partition(), console_spot_check(), mtk_da_chain(), mtk_erase_partition(), mtk_list_partitions(), mtk_partition_manager(), mtk_patch_misc() (+10 more)

### Community 128 - "Community 128"
Cohesion: 0.22
Nodes (20): compare_pit_with_device(), pit_entry_bytes(), compare_pit_empty_pit_aborts(), compare_pit_id_change_is_a_warning_not_an_abort(), compare_pit_identical_pits_have_no_diff(), compare_pit_majority_new_names_aborts_even_when_nothing_is_missing(), compare_pit_minority_new_names_only_warn(), compare_pit_missing_device_partition_aborts() (+12 more)

### Community 129 - "Community 129"
Cohesion: 0.17
Nodes (4): NeverOpeningChannel, pull_file_inner(), SyncChannel, SyncStream<'a, C>

### Community 130 - "Community 130"
Cohesion: 0.18
Nodes (14): candidate_from(), find_samsung_ports(), score_port(), SerialCandidate, candidate(), find_unique_samsung_serial_port(), select_unique_port_none_with_several(), select_unique_port_none_with_zero() (+6 more)

### Community 131 - "Community 131"
Cohesion: 0.21
Nodes (12): AdbShell, a_failed_package_does_not_stop_the_other(), a_pm_failure_output_is_reported_as_failure(), a_pm_failure_output_on_restore_is_reported_as_failure(), disable_runs_pm_uninstall_for_both_packages(), disable_system_updates(), DISABLE_UPDATES_PACKAGES, pm_install_existing_succeeded() (+4 more)

### Community 132 - "Community 132"
Cohesion: 0.24
Nodes (12): DA_BAUD_RATE, run_sla_step(), sla_challenge_step_aborts_when_da_rejects_signature(), sla_challenge_step_aborts_when_fw_info_has_no_challenge(), sla_challenge_step_aborts_when_key_file_unreadable(), sla_challenge_step_aborts_when_key_has_wrong_length(), sla_challenge_step_aborts_when_key_is_all_zero_dummy(), sla_challenge_step_aborts_when_status_read_fails() (+4 more)

### Community 133 - "Community 133"
Cohesion: 0.11
Nodes (16): CRITICAL_EDL_PARTITION_NAMES, EDL_PRODUCT_ID_9008, EDL_VENDOR_ID, find_first_edl_device_info(), FIREHOSE_GREETING_MAGIC, is_edl_device(), KNOWN_EDL_PRODUCT_IDS, SAHARA_ID_FIREHOSE_PROGRAMMER (+8 more)

### Community 134 - "Community 134"
Cohesion: 0.19
Nodes (18): AT_ACTIVATE, AT_CFUN_REBOOT, AT_SWATD_OFF, AT_SWATD_ON, build_csc_sequence(), change_csc_via_at(), CSC_COMMAND_DELAY, CscChangeOutcome (+10 more)

### Community 135 - "Community 135"
Cohesion: 0.13
Nodes (4): mtp_response_name(), MtpDeviceInfo, MtpTransaction, BulkTransport

### Community 136 - "Community 136"
Cohesion: 0.16
Nodes (9): AssetCheck, AssetStatus, HashMismatch, Missing, Ok, ReadError, SizeMismatch, AssetVerificationReport (+1 more)

### Community 137 - "Community 137"
Cohesion: 0.29
Nodes (16): ABC_SHA256, resolve_in(), resolve_in_falls_back_to_second_base(), resolve_in_finds_first_base(), resolve_in_mismatch_everywhere_is_an_error(), resolve_in_missing_names_all_locations(), resolve_present_finds_first_base_with_a_non_empty_file(), sha256_hex() (+8 more)

### Community 139 - "Community 139"
Cohesion: 0.18
Nodes (8): EnableAdbReport, EnableAdbRoundsReport, ok_round(), rapid_rounds_stop_at_cap_when_adb_never_appears(), rapid_rounds_stop_on_non_transport_error_without_transport_flag(), rapid_rounds_stop_on_transport_failure(), rapid_rounds_stop_when_adb_appears(), run_enable_adb_rounds()

### Community 140 - "Community 140"
Cohesion: 0.15
Nodes (13): ApkEntry, ApkKind, Apk, Xapk, collect_folder_files(), install_apk(), install_entry(), install_entry_rejects_empty_serial() (+5 more)

### Community 141 - "Community 141"
Cohesion: 0.14
Nodes (14): MtkAsset, BromDefuse, DaV5, DaV6, DaX, DaXml, ExtloaderV5, ExtloaderV6 (+6 more)

### Community 142 - "Community 142"
Cohesion: 0.14
Nodes (12): storage_name(), storage_type_code(), storage_type_codes_match_penumbra(), xflash_da_ctx_for_hw_code_resolves_sej_base(), xml_da_ctx_args_format(), FlashKind, Emmc, Nand (+4 more)

### Community 143 - "Community 143"
Cohesion: 0.19
Nodes (7): SejError, BadBase, BadLength, Channel, NoBase, NoHwCode, SessionRequired

### Community 144 - "Community 144"
Cohesion: 0.17
Nodes (8): finish_manual_frp_bypass(), manual_bypass_reads_device_info_before_reboot(), manual_bypass_still_reboots_when_device_info_read_fails(), manual_report_preserves_reboot_error_and_does_not_claim_reboot(), manual_report_states_bypass_is_unverified_and_account_removal_comes_first(), ManualFrpReport, RecordingShell, ShellStepResult

### Community 145 - "Community 145"
Cohesion: 0.19
Nodes (8): CliShell, devices(), getprop(), shell(), shell_with_timeout(), open_adb_shell(), OpenedAdbShell, try_cli()

### Community 146 - "Community 146"
Cohesion: 0.16
Nodes (9): DeviceInfo, .FIELDS, error_display_is_english(), flash_progress_defaults_to_phase_one(), FlashProgress, Protocol, Server, or_unknown() (+1 more)

### Community 147 - "Community 147"
Cohesion: 0.24
Nodes (13): bundled_dirs(), bundled_dirs_has_at_least_one(), pick_bundled_loader(), LoaderAsset, LOADERS, loaders_for_soc(), loaders_for_soc_only_returns_that_soc(), resolve_loader() (+5 more)

### Community 149 - "Community 149"
Cohesion: 0.23
Nodes (12): image_id_names_cover_the_firehose_ids(), sahara_image_id_name(), sahara_status_description(), status_table_covers_every_nak_code(), status_table_matches_the_auth_codes_sahara_rs_already_uses(), brom_to_normal_is_fully_covered(), brom_to_normal_steps(), download_to_brom_marks_the_jump_as_the_only_gap() (+4 more)

### Community 150 - "Community 150"
Cohesion: 0.16
Nodes (8): extract_entry(), install_xapk(), read_xapk_manifest(), temp_dir_guards_have_unique_paths(), TempDirGuard, version_code_as_u64(), XapkManifest, XapkSplit

### Community 151 - "Community 151"
Cohesion: 0.25
Nodes (12): asset_dirs(), bundled_dir(), bundled_dir_checks_real_files_are_present(), dir_with_all_files_falls_back_to_second_base(), dir_with_all_files_in(), dir_with_all_files_needs_every_file_present(), PLATFORM_TOOLS_FILES, test_dir() (+4 more)

### Community 152 - "Community 152"
Cohesion: 0.26
Nodes (8): DeviceInfo, finish(), take_extra(), take_extra_or_warn(), take_field(), warn_on_close_error(), read_mtp_info(), close_error_is_a_warning_not_a_silent_success()

### Community 153 - "Community 153"
Cohesion: 0.23
Nodes (7): FileLog, format_timestamp_now(), init_global_file_log(), logger_disabled_when_dir_cannot_be_created(), logger_second_file_in_same_second_gets_suffix(), logger_writes_lines_to_a_file(), now_epoch_secs()

### Community 154 - "Community 154"
Cohesion: 0.27
Nodes (8): human_size(), human_size_matches_tool_units(), cid_gx6bab(), display_shows_cid_and_product(), display_without_cid_omits_cid_and_product(), emmc_info(), FlashInfo, product_name_needs_printable_ascii()

### Community 155 - "Community 155"
Cohesion: 0.20
Nodes (13): at_info(), combine_at_only_when_mtp_fails(), combine_both_sources_merges_at_first(), combine_download_at_only_when_odin_fails(), combine_download_both_sources_merges_at_first(), combine_download_odin_only_when_modem_fails(), combine_mtp_only_when_modem_fails(), merge_does_not_duplicate_extra_keys() (+5 more)

### Community 156 - "Community 156"
Cohesion: 0.23
Nodes (5): SejVariant, V2, V3, V4, xor_data_first_block_only_and_self_inverse()

### Community 158 - "Community 158"
Cohesion: 0.29
Nodes (11): asset_entry_for_rel(), da_bin_extension_is_case_insensitive(), DaSelection, hint_with_entry_wins(), hint_without_entry_falls_back_or_errors(), is_da_bin_file(), load_da_with_entry(), real_oppo_hint_falls_back_to_v5() (+3 more)

### Community 159 - "Community 159"
Cohesion: 0.32
Nodes (12): EPOCH, error_newlines_are_flattened_to_one_line(), FailureReport, format_failure_report(), full_report(), full_report_contains_step_time_ids_soc_and_error(), missing_data_is_omitted_not_invented(), partial_data_keeps_only_what_is_known() (+4 more)

### Community 160 - "Community 160"
Cohesion: 0.35
Nodes (11): FastbootScript, AdbState, fastboot_script_job(), FastbootFlashRequest, launch_fastboot_erase_job(), launch_fastboot_flash_job(), launch_fastboot_script_job(), show_fastboot_erase_confirm_window() (+3 more)

### Community 161 - "Community 161"
Cohesion: 0.15
Nodes (11): NavDestination, AdbFastboot, .ALL, Iphone, Mtk, Portada, QualcommEdl, Samsung (+3 more)

### Community 162 - "Community 162"
Cohesion: 0.22
Nodes (6): PitAliasJobKind, FrpOnly, Full, OriginalPit, PersistentOnly, show_pit_alias_confirm_window()

### Community 163 - "Community 163"
Cohesion: 0.27
Nodes (10): CHIP_DA_TABLE, chip_for_brom_hw_code(), ChipDa, dacode_for_brom_hw_code(), DaMode, damode_for_brom_hw_code(), Legacy, XFlash (+2 more)

### Community 165 - "Community 165"
Cohesion: 0.28
Nodes (12): rescue_falls_back_when_serial_match_read_fails(), rescue_matches_reported_serial_on_composite(), rescue_prefers_serial_match_over_first(), rescue_serial_without_match_returns_first_readable(), rescue_skips_wrong_vid_pid_and_failed_reads(), rescue_two_composites(), rescue_two_devices(), rescue_without_serial_returns_first_readable() (+4 more)

### Community 166 - "Community 166"
Cohesion: 0.24
Nodes (12): ChipFamily, Sc6531E, Sc653x, Ums9117, Unknown, family_for_chip_id(), family_masks_match_spd_dump(), fw_address() (+4 more)

### Community 167 - "Community 167"
Cohesion: 0.27
Nodes (10): DHTB_HEADER_SIZE, DHTB_MAGIC, DhtbHeader, header_bytes(), header_without_signature_block_has_no_signature(), invalid_signature_block_is_ignored(), parse_dhtb_header(), parses_header_and_signature() (+2 more)

### Community 168 - "Community 168"
Cohesion: 0.23
Nodes (10): at_query(), is_valid_imei(), last_reply_line(), parse_svcifpgm(), parse_sysscope(), parse_versname(), imei_values_must_be_14_to_16_ascii_digits(), is_valid_imei_accepts_14_to_16_digits() (+2 more)

### Community 169 - "Community 169"
Cohesion: 0.29
Nodes (12): mi_assistant_action(), mi_assistant_check_roms(), mi_assistant_confirm_yes(), mi_assistant_confirmed(), mi_assistant_connect(), mi_assistant_flash(), mi_assistant_format_frp(), mi_assistant_list_files() (+4 more)

### Community 170 - "Community 170"
Cohesion: 0.20
Nodes (7): hash_stream_limited(), SparseChunkKind, DontCare, Fill, Raw, SparseImageReader, SparseImageReader<R>

### Community 172 - "Community 172"
Cohesion: 0.20
Nodes (7): autofill_slots(), classify_firmware_file(), collect_enabled_slots(), autofill_slots_picks_first_alphabetical_per_slot(), classify_firmware_file_recognizes_slots_by_prefix(), classify_firmware_file_rejects_non_firmware_names(), collect_enabled_slots_excludes_disabled_and_empty()

### Community 173 - "Community 173"
Cohesion: 0.22
Nodes (11): load(), find_adb(), adb_reboot(), apk_install(), apk_manage_lists(), device_app_backup(), device_app_uninstall(), pick_apk_entry() (+3 more)

### Community 174 - "Community 174"
Cohesion: 0.20
Nodes (9): AdbRebootMode, .ALL, Bootloader, Download, PowerOff, Recovery, System, find_installed_tool() (+1 more)

### Community 175 - "Community 175"
Cohesion: 0.20
Nodes (3): AuthSession, FakeAuthSession, TargetConfig

### Community 176 - "Community 176"
Cohesion: 0.33
Nodes (9): device_info(), display_lines_only_shows_present_fields_in_fixed_order(), empty_output_gives_empty_info(), IphoneInfo, parse_ideviceinfo_output(), parse_ignores_blank_lines_and_lines_without_colon(), parse_keeps_first_value_on_duplicate_key(), parse_sample_reads_known_fields() (+1 more)

### Community 177 - "Community 177"
Cohesion: 0.31
Nodes (3): load_from_file_missing_names_the_file(), XFlashDaCtx, XFlashExtension

### Community 178 - "Community 178"
Cohesion: 0.40
Nodes (11): box_at(), find_commit_box(), int_data_at(), one_partition_flash_replies(), send_pit_uses_odin4_subcommands_not_dump_ones(), slice_commit_legacy_layout_for_cp_on_protocol_2(), slice_commit_unified_layout_for_ap_on_protocol_2(), written_int_data() (+3 more)

### Community 179 - "Community 179"
Cohesion: 0.31
Nodes (5): is_xiaomi(), is_xiaomi_device(), other_vids_are_not_xiaomi(), XIAOMI_VENDOR_ID, xiaomi_vid_is_detected()

### Community 180 - "Community 180"
Cohesion: 0.20
Nodes (8): FastbootRebootMode, .ALL, Bootloader, Edl, PowerOff, Recovery, System, reboot_modes_have_unique_labels()

### Community 181 - "Community 181"
Cohesion: 0.40
Nodes (8): detail_row(), device(), method_panel(), method_panel_maps_each_known_method_to_its_panel(), method_row(), model_matches(), model_search_is_case_insensitive_and_matches_model_code(), show_tested_devices()

### Community 182 - "Community 182"
Cohesion: 0.27
Nodes (7): SlaFailed, FakeSlaSession, read_sla_key_file(), sla_challenge_step(), sla_signature_must_be_exactly_256_bytes(), sla_signature_rejects_the_all_zero_dummy(), validate_sla_signature()

### Community 183 - "Community 183"
Cohesion: 0.24
Nodes (8): should_reboot_after_flash(), flashed_entry(), reboot_decision_cancelled_is_false(), reboot_decision_empty_report_is_false(), reboot_decision_failed_report_is_false(), reboot_decision_success_with_erase_only_is_true(), reboot_decision_success_with_partitions_is_true(), reboot_decision_success_with_pit_only_is_true()

### Community 184 - "Community 184"
Cohesion: 0.28
Nodes (6): CANCEL, cancel_flag_roundtrip(), request_cancel(), begin_with_transport_handshake_stops_on_cancel(), dump_pit_respects_cancel_before_first_block(), overwrite_partitions_with_zeros_respects_cancel()

### Community 185 - "Community 185"
Cohesion: 0.33
Nodes (9): restore(), RestoreReport, run_streaming(), args_without_ecid_skip_it(), erase_args_use_erase_and_no_variant(), idevicerestore_args(), RestoreOptions, update_args_use_variant_and_no_erase() (+1 more)

### Community 186 - "Community 186"
Cohesion: 0.42
Nodes (8): run_auth_step(), send_auth_step_aborts_when_auth_file_unreadable(), send_auth_step_aborts_when_brom_rejects_auth(), send_auth_step_sends_auth_when_daa_active(), send_auth_step_sends_auth_when_target_config_fails(), send_auth_step_skips_auth_when_daa_off(), send_auth_step_skips_empty_auth_silently(), write_temp_auth()

### Community 187 - "Community 187"
Cohesion: 0.22
Nodes (5): build_request_box(), erase_userdata_request_box(), framing_serial_matches_request_box(), request_box_truncates_int_data_at_nine(), SharedStream

### Community 188 - "Community 188"
Cohesion: 0.22
Nodes (9): set_info_field(), set_info_field_sets_each_field(), WPD_INFO_KEYS, WpdInfoField, FirmwareVersion, FriendlyName, Manufacturer, Model (+1 more)

### Community 189 - "Community 189"
Cohesion: 0.32
Nodes (3): note_error(), fastboot_var(), fill_from_chip_info()

### Community 191 - "Community 191"
Cohesion: 0.36
Nodes (4): run(), run_section(), current_day(), Frp14AttemptLog

### Community 194 - "Community 194"
Cohesion: 0.32
Nodes (3): TransportKind, Mtp, Odin

### Community 195 - "Community 195"
Cohesion: 0.29
Nodes (6): interval, updates, directory, package-ecosystem, schedule, version

### Community 196 - "Community 196"
Cohesion: 0.29
Nodes (5): SparseError, BlockCountMismatch, Crc32Mismatch, NotSparse, UnknownChunkType

### Community 197 - "Community 197"
Cohesion: 0.29
Nodes (6): SparseChunk, SparseChunkType, Crc32, DontCare, Fill, Raw

### Community 198 - "Community 198"
Cohesion: 0.33
Nodes (5): FlashProgress, progress_callback(), progress_callback_dedups_and_steps(), progress_callback_does_not_log_new_partition_first_chunk_when_disabled(), progress_callback_logs_first_chunk_of_new_partition_when_configured()

### Community 199 - "Community 199"
Cohesion: 0.33
Nodes (5): TestOutcome, Failed, Inconclusive, Partial, Passed

### Community 200 - "Community 200"
Cohesion: 0.33
Nodes (4): LegacyUsbSpeed, FullSpeed, HighSpeed, UltraHighSpeed

### Community 201 - "Community 201"
Cohesion: 0.33
Nodes (4): Frp14StepKind, Adb, Diagnostic, Manual

### Community 202 - "Community 202"
Cohesion: 0.70
Nodes (3): CarbonaraPayload, get_carbonara_payload(), MT6765_CARBONARA

### Community 203 - "Community 203"
Cohesion: 0.40
Nodes (4): DaBootMode, Fastboot, HomeScreen, Normal

### Community 204 - "Community 204"
Cohesion: 0.40
Nodes (4): SpdStage, BootRom, Fdl1, Fdl2

### Community 205 - "Community 205"
Cohesion: 0.83
Nodes (3): decode_ico_dib(), decode_ico_largest(), load_window_icon()

### Community 207 - "Community 207"
Cohesion: 0.67
Nodes (4): iphone_enter_recovery_action(), iphone_info_action(), pick_iphone_udid(), warn_apple_prerequisite()

### Community 209 - "Community 209"
Cohesion: 0.67
Nodes (3): ChainStart, Fresh, Preconnected

## Knowledge Gaps
- **538 isolated node(s):** `Auto`, `BadEntrySize`, `EntriesOutOfRange`, `EntryArrayOverflow`, `GptChecksumMismatch` (+533 more)
  These have ≤1 connection - possible missing edges. (Counts symbols only; 1652 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **16 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `ChannelError` connect `Community 4` to `Community 2`, `Community 3`, `Community 6`, `Community 7`, `Community 8`, `Community 9`, `Community 10`, `Community 11`, `Community 13`, `Community 14`, `Community 16`, `Community 18`, `Community 19`, `Community 20`, `Community 22`, `Community 23`, `Community 24`, `Community 25`, `Community 26`, `Community 27`, `Community 31`, `Community 32`, `Community 33`, `Community 34`, `Community 36`, `Community 37`, `Community 38`, `Community 39`, `Community 40`, `Community 41`, `Community 43`, `Community 45`, `Community 47`, `Community 48`, `Community 49`, `Community 50`, `Community 51`, `Community 52`, `Community 53`, `Community 54`, `Community 55`, `Community 56`, `Community 57`, `Community 58`, `Community 60`, `Community 61`, `Community 62`, `Community 63`, `Community 67`, `Community 68`, `Community 69`, `Community 71`, `Community 73`, `Community 76`, `Community 77`, `Community 78`, `Community 79`, `Community 80`, `Community 81`, `Community 84`, `Community 85`, `Community 86`, `Community 90`, `Community 91`, `Community 92`, `Community 93`, `Community 94`, `Community 97`, `Community 98`, `Community 106`, `Community 109`, `Community 115`, `Community 118`, `Community 119`, `Community 122`, `Community 123`, `Community 124`, `Community 127`, `Community 130`, `Community 131`, `Community 132`, `Community 133`, `Community 134`, `Community 135`, `Community 138`, `Community 139`, `Community 143`, `Community 144`, `Community 145`, `Community 146`, `Community 152`, `Community 157`, `Community 160`, `Community 164`, `Community 165`, `Community 168`, `Community 171`, `Community 174`, `Community 175`, `Community 176`, `Community 180`, `Community 182`, `Community 185`, `Community 189`, `Community 194`, `Community 202`?**
  _High betweenness centrality (0.359) - this node is a cross-community bridge._
- **Are the 4 inferred relationships involving `ChannelError` (e.g. with `GptReadEvent` and `read_gpt_table_with_reader()`) actually correct?**
  _`ChannelError` has 4 INFERRED edges - model-reasoned connections that need verification._
- **What connects `Auto`, `BadEntrySize`, `EntriesOutOfRange` to the rest of the system?**
  _538 weakly-connected nodes found - possible missing edges._
- **Should `Community 0` be split into smaller, more focused modules?**
  _Cohesion score 0.06234920634920635 - nodes in this community are weakly interconnected._
- **Why does `GuiApp` connect `Community 0` to `Community 1`, `Community 130`, `Community 3`, `Community 7`, `Community 12`, `Community 17`, `Community 20`, `Community 29`, `Community 30`, `Community 160`, `Community 162`, `Community 42`, `Community 44`, `Community 181`, `Community 64`, `Community 71`, `Community 110`, `Community 113`, `Community 114`, `Community 115`, `Community 116`, `Community 126`?**
  _High betweenness centrality (0.033) - this node is a cross-community bridge._
- **Should `Community 1` be split into smaller, more focused modules?**
  _Cohesion score 0.02890322580645161 - nodes in this community are weakly interconnected._
- **Why does `UsbDevice` connect `Community 7` to `Community 0`, `Community 1`, `Community 34`, `Community 160`, `Community 3`, `Community 2`, `Community 133`, `Community 71`, `Community 98`, `Community 12`, `Community 48`, `Community 17`, `Community 113`, `Community 18`, `Community 87`, `Community 88`, `Community 57`, `Community 126`?**
  _High betweenness centrality (0.024) - this node is a cross-community bridge._