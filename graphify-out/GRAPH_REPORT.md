# Graph Report - lazaro-jesus-upgraded-robot  (2026-12-13)

## Corpus Check
- cluster-only mode — file stats not available

## Summary
- 7150 nodes · 20334 edges · 216 communities (203 shown, 13 thin omitted)
- Extraction: 90% EXTRACTED · 10% INFERRED · 0% AMBIGUOUS · INFERRED: 2010 edges (avg confidence: 0.84)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `ec55b4fe`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- app.rs
- mtk/mod.rs
- send_line
- OdinSession
- apk_icon.rs
- sideload.rs
- ChannelError
- da/backup.rs
- DaSession
- panels_miassistant.rs
- pathbuf
- legacy.rs
- GuiApp
- firmware_tar/tests.rs
- xflash.rs
- odin/mod.rs
- panels_samsung.rs
- seccfg.rs
- iphone/assets.rs
- iphone/cli.rs
- server.rs
- UsbDevice
- patch_misc.rs
- sahara.rs
- xml.rs
- mtk/procedures.rs
- emi.rs
- PmtTable
- run_tar_flash
- vip.rs
- BulkChannel
- panels_devices.rs
- XFlashSession
- adb.rs
- GptTable
- device_apps.rs
- JobOutput
- firehose.rs
- da/restore.rs
- Panel
- BromSerialSession
- ChainMsg
- SeccfgV3Error
- seccfg_v3.rs
- menu.rs
- sync.rs
- script.rs
- frp/mod.rs
- SpdError
- diagnostics.rs
- adb/cli.rs
- afc.rs
- MiAssistantError
- super
- usb_monitor.rs
- pit_alias.rs
- FastbootCli
- cancel_requested
- report.rs
- SeccfgAlgo
- qualcomm/mod.rs
- brom_serial.rs
- FirehoseSession
- odin/tests.rs
- post_flash.rs
- device_info/tests.rs
- vcom.rs
- iphone/restore.rs
- panels_apk_manager.rs
- tested_devices.rs
- samsung/transport.rs
- file_log.rs
- panels_edl_firehose.rs
- pickers.rs
- transport_detect.rs
- apps.rs
- parser.rs
- build_sahara_packet
- run_section_action
- iphone/backup.rs
- da/assets.rs
- pac.rs
- lk_patch.rs
- manifest.rs
- sparse.rs
- sej.rs
- .new
- AtResult
- MtpSession
- odin_response
- run
- SerialTransport
- sej_ext.rs
- Frp14Guide
- parse_pit
- main.rs
- gpt.rs
- .start
- wpd_com.rs
- huawei/procedures.rs
- pick_device_by_mode
- samsung.rs
- syslog.rs
- wpd.rs
- spreadtrum/mod.rs
- duration
- read_adb_info
- da_chain.rs
- SeccfgV3Attr
- SaharaSession
- encode_lz4_frame
- GptError
- panels_spd.rs
- MtkDevice
- bootloader.rs
- Section
- scatter.rs
- DeviceMode
- Brand
- KirinSoc
- frp14.rs
- samsung/mtp.rs
- create_instance
- build.rs
- OdinOpener
- apk_manager.rs
- SeccfgLock
- SeccfgMsg
- MtpReader<'a>
- lz4.rs
- fake_session_with_replies
- error_text_color
- models_column.rs
- TestMethod
- identity
- steps
- nvme.rs
- DaExtError
- le_u32
- validate_erase_range
- settings.rs
- extensions.rs
- csc_at.rs
- .new
- is_userdata_name
- dfu.rs
- AssetVerificationReport
- FlashKind
- SejParams
- OdinTransport
- detect.rs
- AdbRebootMode
- SerialChannel
- MtkAsset
- ChainOut
- port_wait.rs
- logos.rs
- panels_tested_devices.rs
- crash.rs
- send_auth_step
- .from_transport
- ManualFrpReport
- FrpAtSession
- ApkEntry
- open_adb_shell
- modes.rs
- DaFile
- types.rs
- read_mtp_info
- FlashInfo
- ramdump.rs
- EnableAdbReport
- rescue_wpd_info
- select.rs
- failure_report.rs
- huawei_log
- chips.rs
- chip.rs
- dhtb.rs
- ApkManagerStore
- NavDestination
- XFlashExtension
- test_dir
- XmlExtension
- .add_entry
- SharedStream
- qualcomm/transport.rs
- WpdInfoField
- read_mtk_info
- open_console_firehose
- Frp14AttemptLog
- download_brom_switch.rs
- .to_dataset
- TransportKind
- updates
- find_installed_adb
- logos_data.rs
- LegacyUsbSpeed
- SparseChunkType
- FakeEdlTransport
- .from
- Seek
- install_xapk
- sahara_status.rs
- SpdStage
- StepState
- dump_memory_64bit_reads_table_and_regions_then_resets
- ComPtr<T>
- read_spd_info
- ChainStart
- find_first_edl_device_info
- aleja-tool

## God Nodes (most connected - your core abstractions)
1. `ChannelError` - 799 edges
2. `GuiApp` - 232 edges
3. `UsbDevice` - 144 edges
4. `MiAssistantError` - 129 edges
5. `send_line()` - 121 edges
6. `DaSession` - 113 edges
7. `JobEvent` - 111 edges
8. `OdinSession` - 97 edges
9. `run_section_action()` - 92 edges
10. `GptTable` - 81 edges

## Surprising Connections (you probably didn't know these)
- `combine_neither_without_details_still_fails()` --calls--> `combine_samsung_info()`  [INFERRED]
  src/device_info/tests.rs → src/device_info/samsung.rs
- `raw_backup_inspects_and_verifies()` --calls--> `sha256_hex()`  [INFERRED]
  src/mtk/da/restore.rs → build.rs
- `sparse_roundtrip_through_backup_writer_verifies()` --calls--> `sha256_hex()`  [INFERRED]
  src/mtk/da/restore.rs → build.rs
- `verify_rejects_backup_without_sidecar_hash_mismatch()` --calls--> `sha256_hex()`  [INFERRED]
  src/mtk/da/restore.rs → build.rs
- `fill_from_chip_info()` --references--> `ChipInfo`  [INFERRED]
  src/device_info/mtk.rs → src/mtk/mod.rs

## Import Cycles
- 1-file cycle: `src/gui/app.rs -> src/gui/app.rs`
- 1-file cycle: `src/xiaomi/bootloader.rs -> src/xiaomi/bootloader.rs`
- 1-file cycle: `src/xiaomi/mod.rs -> src/xiaomi/mod.rs`
- 1-file cycle: `src/navigation.rs -> src/navigation.rs`
- 1-file cycle: `src/gui/panels_edl_firehose.rs -> src/gui/panels_edl_firehose.rs`
- 1-file cycle: `src/samsung/odin/mod.rs -> src/samsung/odin/mod.rs`
- 1-file cycle: `src/gui/stepper.rs -> src/gui/stepper.rs`
- 1-file cycle: `src/qualcomm/loaders.rs -> src/qualcomm/loaders.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_devices.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_spd.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/logos.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_xiaomi.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_iphone.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_huawei.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/models_column.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_samsung.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_adb.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_frp.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_mtk.rs -> src/gui/app.rs`
- 2-file cycle: `src/gui/app.rs -> src/gui/panels_device_apps.rs -> src/gui/app.rs`

## Communities (216 total, 13 thin omitted)

### Community 0 - "app.rs"
Cohesion: 0.03
Nodes (65): adb_fastboot_section_holds_its_panels(), all_panels(), decode_ico_dib(), decode_ico_largest(), destination_distribution_matches_panels(), destination_matches_the_destination_listing_each_panel(), destinations_cover_every_panel_once(), go_to_destination_opens_the_entry_panel() (+57 more)

### Community 1 - "mtk/mod.rs"
Cohesion: 0.03
Nodes (64): BromSession, chip_details(), chip_details_knows_mt6765(), chip_name(), chip_name_knows_mt6765(), ChipDetails, ChipInfo, CMD_GET_BROM_VER (+56 more)

### Community 2 - "send_line"
Cohesion: 0.05
Nodes (91): DoneGuard, JobEvent, AfcEntries, AfcEntriesBegin, AtManualReply, DeviceApps, Done, FrpAtPhase (+83 more)

### Community 3 - "OdinSession"
Cohesion: 0.05
Nodes (18): Lz4CompressedSlice, check_flash_bounds(), DownloadInfo, ExclusivePortGuard, ExclusivePortRegistry, FakeOdinTransport, FakeTransportControls, FlashProgressTracker (+10 more)

### Community 4 - "apk_icon.rs"
Cohesion: 0.06
Nodes (89): adaptive_icon_resolves_to_foreground_png(), adaptive_icon_without_foreground_returns_none(), adaptive_icon_xml_falls_back(), ANDROID_NS, build_adaptive_xml(), build_arsc(), build_manifest(), build_string_pool() (+81 more)

### Community 5 - "sideload.rs"
Cohesion: 0.06
Nodes (71): clear_cancel(), pkg_rom(), RomValidation, block_len(), block_math_offsets_lengths_and_total(), block_offset(), cancel_error(), classify_final_message() (+63 more)

### Community 6 - "ChannelError"
Cohesion: 0.03
Nodes (19): ChannelError, Auth, Cancelled, Transfer, Usb, serial_err(), FakeInfoSession, StubShell (+11 more)

### Community 7 - "da/backup.rs"
Cohesion: 0.07
Nodes (71): backup_partition_to_file(), backup_partition_to_sparse_file(), BACKUP_SIDECAR_RESERVE, BACKUP_STREAM_CHUNK, BackupError, AlreadyExists, Channel, InsufficientDiskSpace (+63 more)

### Community 8 - "DaSession"
Cohesion: 0.05
Nodes (21): BoundsMode, PartitionResolved, Strict, DaBootMode, Fastboot, HomeScreen, Normal, DaSession (+13 more)

### Community 9 - "panels_miassistant.rs"
Cohesion: 0.06
Nodes (70): ask_flash_erase_confirmation(), clear_yes_on_reentry(), clear_yes_when_job_done(), default_state_points_at_cache_and_recovery_log(), FlashEraseRequest, MiAssistantState, rom_erase_line(), rom_erase_line_marks_unverified_erase() (+62 more)

### Community 10 - "pathbuf"
Cohesion: 0.06
Nodes (58): finish_nand_erase(), flash_firmware_slots(), flash_firmware_slots_with_plans(), flash_one_firmware_file(), flash_planned_entry(), flash_tar_data(), with_partial_write_note(), firmware_kind_of() (+50 more)

### Community 11 - "legacy.rs"
Cohesion: 0.03
Nodes (79): DramConfig, be_u16(), be_u32(), be_u64(), bounds_enforce_known_total_and_never_truncate(), bounds_refuse_unknown_total_for_raw_writes(), build_stage2_setup(), check_bounds_against_total() (+71 more)

### Community 12 - "GuiApp"
Cohesion: 0.09
Nodes (70): GuiApp, panel_button_enabled(), selected_device_in_mode(), selected_device_line(), afc_entry_display(), afc_entry_display_marks_dirs_and_sizes_files(), afc_join_and_parent_paths(), afc_join_path() (+62 more)

### Community 13 - "firmware_tar/tests.rs"
Cohesion: 0.07
Nodes (80): inspect_firmware_file(), planned_session_total_bytes_with_plans(), compare_pit_with_device(), map_plan_to_pit(), pit_entry_bytes(), verify_tar_md5(), should_reboot_after_flash(), compare_pit_empty_pit_aborts() (+72 more)

### Community 14 - "xflash.rs"
Cohesion: 0.03
Nodes (77): CarbonaraPayload, get_carbonara_payload(), MT6765_CARBONARA, pack_read_write_params(), pack_read_write_params_matches_mtkclient_layout(), sla_challenge_from_dev_fw_info(), sla_challenge_is_bytes_4_to_20_of_dev_fw_info(), SLA_CHALLENGE_LEN (+69 more)

### Community 15 - "odin/mod.rs"
Cohesion: 0.04
Nodes (66): CRITICAL_PARTITION_NAMES, FRP_PARTITION_NAME, is_critical_partition_name(), is_critical_partition_name_matches_known_criticals(), is_userdata_name_accepts_both_spellings(), MISC_PARTITION_NAME, PRELOADER_PARTITION_NAME, USERDATA_PARTITION_NAME (+58 more)

### Community 16 - "panels_samsung.rs"
Cohesion: 0.05
Nodes (61): JobOutcome, Cancelled, Error, Ok, Unknown, refresh_adb_scan(), show_adb_bypass_section(), apply_autofill() (+53 more)

### Community 17 - "seccfg.rs"
Cohesion: 0.06
Nodes (63): SECCFG_PARTITION_NAME, aes256_cbc_decrypt_sw(), aes256_cbc_encrypt_sw(), build_changes_lock_and_rehashes(), build_rejects_hw_without_session(), build_seccfg_bytes(), build_seccfg_bytes_with_session(), locate_seccfg() (+55 more)

### Community 18 - "iphone/assets.rs"
Cohesion: 0.06
Nodes (66): asset_dirs(), bundled_dir(), bundled_dir_checks_real_files_are_present(), dir_with_all_files_falls_back_to_second_base(), dir_with_all_files_in(), dir_with_all_files_needs_every_file_present(), PLATFORM_TOOLS_FILES, test_dir() (+58 more)

### Community 19 - "iphone/cli.rs"
Cohesion: 0.06
Nodes (54): AFC_ROOT, PHOTOS_DIR, uninstall_success_marker(), backup_args(), BackupOptions, APPLE_MOBILE_DEVICE_HINT, apple_mobile_device_status(), apple_status_is_missing_driver_off_windows() (+46 more)

### Community 20 - "server.rs"
Cohesion: 0.06
Nodes (49): check_roms(), aes_decrypt(), aes_decrypt_rejects_bad_padding(), aes_encrypt(), AES_IV, AES_KEY, aes_roundtrip_with_validation_key(), block_with_padding() (+41 more)

### Community 21 - "UsbDevice"
Cohesion: 0.07
Nodes (48): PortAppearance, find_device_info(), list_devices(), UsbDevice, selected_device_in_modes(), backup_partition_for_erase(), erase_partition_with_spot_check(), finish_chain() (+40 more)

### Community 22 - "patch_misc.rs"
Cohesion: 0.05
Nodes (60): BCB_COMMAND, BCB_COMMAND_LEN, BCB_COMMAND_OFFSET, BCB_LEN, BCB_RECOVERY, BCB_RECOVERY_LEN, BCB_RECOVERY_OFFSET, BCB_RESERVED_LEN (+52 more)

### Community 23 - "sahara.rs"
Cohesion: 0.03
Nodes (63): build_sahara_packet_encodes_cmd_length_and_payload(), dump_memory_32bit_reads_table_and_regions_then_resets(), mem_debug_packet(), parse_image_map(), parse_image_map_accepts_empty_and_pairs(), parse_image_map_rejects_bad_items(), region32_entry(), SAHARA_CMD_GET_SOFTWARE_VERSION_SBL (+55 more)

### Community 24 - "xml.rs"
Cohesion: 0.07
Nodes (35): XF_HEADER_SIZE, XF_MAGIC, XF_MAX_PACKET, XF_MAX_PARTITION_NAME, XF_TYPE_MESSAGE, XF_TYPE_PROTOCOL_FLOW, check_within_known_total(), parse_hw_info_xml() (+27 more)

### Community 25 - "mtk/procedures.rs"
Cohesion: 0.05
Nodes (52): GptPartition, BACKUP_WHOLE_READ_LIMIT, user_area_params_match_mtkclient_storage(), xf_storage_for_flash_kind(), xf_user_area_params(), xf_user_parttype(), default_wipe_data_is_userdata_only(), DEFAULT_WIPE_DATA_PARTITIONS (+44 more)

### Community 26 - "emi.rs"
Cohesion: 0.05
Nodes (47): blob_of(), dram_id_reverses_each_u32(), dram_match_keys(), DramType, Lpddr3, Lpddr4x, Unknown, EMI_BLOADER_INFO (+39 more)

### Community 27 - "PmtTable"
Cohesion: 0.06
Nodes (53): entry_32(), entry_58(), entry_60(), parse_entries(), parse_entry(), parse_ok(), parse_pmt(), parses_32_bit_entries() (+45 more)

### Community 28 - "run_tar_flash"
Cohesion: 0.05
Nodes (36): GuiTarFlashUi, ConsoleTarFlashUi, FlashableEntry, run_tar_flash(), TarFlashInput, TarFlashLang, English, Spanish (+28 more)

### Community 29 - "vip.rs"
Cohesion: 0.07
Nodes (37): EdlChannel, ack_packet(), active_session_with_chained(), before_packet_errors_when_chained_tables_run_out(), before_packet_is_a_noop_when_disabled(), before_packet_sends_the_signed_table_when_tables_provided(), chained_table_is_sent_after_53_frames(), demote_disables_vip_without_sending_tables() (+29 more)

### Community 30 - "BulkChannel"
Cohesion: 0.06
Nodes (15): Device, BulkChannel, NotFound, Protocol, WrongMode, DEFAULT_FALLBACK_PAIRS, DEFAULT_TIMEOUT, find_first_device_info() (+7 more)

### Community 31 - "panels_devices.rs"
Cohesion: 0.07
Nodes (41): job_outcome_color(), card(), launch_read_info(), output_line_class(), OutputLineClass, Error, Ok, Plain (+33 more)

### Community 32 - "XFlashSession"
Cohesion: 0.10
Nodes (10): le_u32(), le_u64(), ufs_flash_info_uses_lu0_as_total(), xflash_error_description(), xflash_header(), XFlashEmmcInfo, XFlashNandInfo, XFlashNorInfo (+2 more)

### Community 33 - "adb.rs"
Cohesion: 0.06
Nodes (32): accept_cnxn(), accept_cnxn_validates_command_and_maxdata(), ADB_CMD_ATTEMPTS, adb_cmd_response_data(), adb_cmd_response_data_accumulates_multi_packet_replies(), ADB_MAX_DATA, ADB_VERSION, AdbConnection (+24 more)

### Community 34 - "GptTable"
Cohesion: 0.09
Nodes (43): GptTable, resolve_partition(), MtkSeccfgRequest, MtkSeccfgRestoreRequest, backup_saved_emits_event_before_confirmation(), emit_seccfg_backup_saved(), finish_chain(), launch_seccfg_restore_job() (+35 more)

### Community 35 - "device_apps.rs"
Cohesion: 0.08
Nodes (44): app_apk_paths(), app_apk_paths_rejects_invalid_package_and_empty_output(), backup_app(), backup_plan(), backup_plan_keeps_remote_names_in_the_dest_dir(), backup_plan_skips_paths_without_a_file_name(), BackupFile, default_backup_dir() (+36 more)

### Community 36 - "JobOutput"
Cohesion: 0.04
Nodes (56): JobOutput, AdbReboot, .ALL, ApkManager, EdlErase, EdlGpt, EdlProgram, EdlRawprogram (+48 more)

### Community 37 - "firehose.rs"
Cohesion: 0.05
Nodes (45): BACKUP_ENV_LOCK, backup_plan_reads_small_partitions_whole_and_streams_large_ones(), backup_plan_skips_userdata_at_any_size(), check_readback(), critical_edl_check_also_covers_the_shared_list(), critical_edl_check_is_case_and_space_insensitive(), critical_edl_check_rejects_non_critical_names(), critical_edl_names_are_all_critical() (+37 more)

### Community 38 - "da/restore.rs"
Cohesion: 0.07
Nodes (42): sha256_hex(), SPARSE_BLOCK_SIZE, SPARSE_CHUNK_CRC32, SPARSE_CHUNK_DONT_CARE, SPARSE_CHUNK_FILL, SPARSE_CHUNK_RAW, SPARSE_FILE_HEADER_SIZE, SPARSE_MAJOR_VERSION (+34 more)

### Community 39 - "Panel"
Cohesion: 0.04
Nodes (52): Panel, AdbReboot, ApkManager, DeviceApps, EdlErase, EdlGpt, EdlProgram, EdlRawprogram (+44 more)

### Community 40 - "BromSerialSession"
Cohesion: 0.06
Nodes (9): BromSerialSession, BromMode, Brom, Preloader, find_first_device_info(), MtkChannel, Nusb, Rusb (+1 more)

### Community 41 - "ChainMsg"
Cohesion: 0.05
Nodes (52): ChainMsg, AuthAccepted, BromVersionFailed, ChipInfoFailed, Da2BootFailed, Da2Running, DaaOff, DaAutoSelected (+44 more)

### Community 42 - "SeccfgV3Error"
Cohesion: 0.09
Nodes (44): HwCrypt, build_seccfg_v3_bytes_with_hw(), build_seccfg_v3_bytes_with_session(), check_sej_len(), decrypt_inner(), decrypt_inner_with_hw(), decrypt_inner_with_transport(), detect_inner_algorithm() (+36 more)

### Community 43 - "seccfg_v3.rs"
Cohesion: 0.06
Nodes (49): build_lock_from_verified_or_custom_is_invalid_transition(), build_lock_unlock_roundtrips(), build_rejects_hw_without_session(), build_same_state_is_noop(), build_seccfg_v3_bytes(), detect_seccfg_format_works(), InnerVerify, At0x850 (+41 more)

### Community 44 - "menu.rs"
Cohesion: 0.07
Nodes (35): missing_apps_files(), is_iphone_device(), apk_manage_lists(), ask_password(), iphone_dfu_entry_action(), iphone_dfu_query_action(), iphone_exit_recovery_action(), iphone_restore_action() (+27 more)

### Community 45 - "sync.rs"
Cohesion: 0.08
Nodes (39): CANCEL, cancel_flag_roundtrip(), request_cancel(), silent_handshake_aborts_promptly_when_stop_is_requested(), chunked(), data_reply(), dnt2(), DNT2_HEADER_LEN (+31 more)

### Community 46 - "script.rs"
Cohesion: 0.07
Nodes (37): FASTBOOT_RECONNECT_TIMEOUT, attr(), base(), bat_command_part(), bat_parses_the_xiaomi_example(), bat_rejects_unknown_commands_and_variable_fastboot(), bat_skips_serial_args_and_hardcoded_serials(), decode_xml_entities() (+29 more)

### Community 47 - "frp/mod.rs"
Cohesion: 0.06
Nodes (40): adb_connect_hint(), adb_hint_for_cli_launch_failure_checks_bundled_files(), adb_hint_for_missing_cli_device_checks_authorization(), adb_hint_none_for_other_errors(), adb_interface_absent_when_empty(), adb_interface_absent_without_adb(), ADB_INTERFACE_CLASS, adb_interface_found_in_composite() (+32 more)

### Community 48 - "SpdError"
Cohesion: 0.11
Nodes (16): find_spreadtrum_download_info(), SpdSession, build_packet(), ChecksumMode, Fdl, Xmodem, crc16_xmodem(), decode_frame() (+8 more)

### Community 49 - "diagnostics.rs"
Cohesion: 0.08
Nodes (39): battery_info(), args_put_udid_first_and_omit_empty_udid(), battery_display_lines_show_health_and_charge(), battery_gas_gauge_args(), BATTERY_IOREG_ENTRIES, battery_ioregentry_args(), BATTERY_PLIST, BatteryInfo (+31 more)

### Community 50 - "adb/cli.rs"
Cohesion: 0.07
Nodes (39): ADB_ENABLED, ADB_FLAG_TEST_LOCK, check_install_output(), check_install_output_failure_wins_over_success(), check_install_output_rejects_without_success(), check_uninstall_output(), check_uninstall_output_failure_wins_over_success(), check_uninstall_output_success_failure_and_empty() (+31 more)

### Community 51 - "afc.rs"
Cohesion: 0.10
Nodes (36): AFC_CHUNK, AFC_SHORT_TIMEOUT, AFC_TRANSFER_TIMEOUT, AfcDeviceInfo, AfcTarget, AppDocuments, Media, check_apple_mobile_device() (+28 more)

### Community 52 - "MiAssistantError"
Cohesion: 0.08
Nodes (20): SideloadChannel, list_files(), NeverOpeningChannel, pull_file_inner(), SyncChannel, SyncStream<'a, C>, error_display_is_english(), MiAssistantError (+12 more)

### Community 53 - "super"
Cohesion: 0.07
Nodes (42): ERASE_IO_CHUNK, FDL_CHUNK_SIZE, PARTITION_ENTRY_SIZE, PARTITION_NAME_UNITS, READ_CHUNK_SIZE, select_partition_packet(), select_partition_packet_layout_matches_spd_dump(), select_partition_packet_rejects_bad_names() (+34 more)

### Community 54 - "usb_monitor.rs"
Cohesion: 0.09
Nodes (35): detect_mode(), edl_by_pid_is_edl(), fastboot_is_fastboot(), generic_composite_mtp_adb_is_adb(), has_interface(), has_interface_matches_exact_triple(), iface(), InterfaceSummary (+27 more)

### Community 55 - "pit_alias.rs"
Cohesion: 0.10
Nodes (36): alias_allows_target_adjacent_to_critical_partition(), alias_allows_target_overlapping_noncritical_partition(), alias_ignores_zero_block_critical_partition(), alias_rejects_missing_target(), alias_rejects_missing_userdata(), alias_rejects_target_range_overlapping_critical_partition(), alias_rejects_userdata_as_its_own_target(), alias_rejects_zero_block_count_target() (+28 more)

### Community 56 - "FastbootCli"
Cohesion: 0.07
Nodes (29): fastboot_erase(), fastboot_erase_and_set_active_validate_without_spawning(), fastboot_flash(), fastboot_flash_validates_without_spawning(), fastboot_oem(), fastboot_oem_device_info(), fastboot_oem_edl(), fastboot_reboot() (+21 more)

### Community 57 - "cancel_requested"
Cohesion: 0.12
Nodes (14): cancel_requested(), sleep_or_cancel(), check_handshake_deadline(), check_handshake_not_cancelled(), deadline_check_fails_only_after_the_timeout(), handshake_no_answer_error(), HANDSHAKE_NO_ANSWER_HINT, handshake_timeout_error() (+6 more)

### Community 58 - "report.rs"
Cohesion: 0.10
Nodes (28): InstalledApp, LocalBackup, AppleMobileDeviceStatus, Available, MissingDriver, ServiceNotRunning, display_lines_only_shows_present_fields_in_fixed_order(), empty_output_gives_empty_info() (+20 more)

### Community 59 - "SeccfgAlgo"
Cohesion: 0.09
Nodes (20): build_seccfg_bytes_with_hw(), HwCryptOps, HwError, BadLength, Extension, Sej, SeccfgAlgo, Hw (+12 more)

### Community 60 - "qualcomm/mod.rs"
Cohesion: 0.09
Nodes (40): CRITICAL_EDL_PARTITION_NAMES, EDL_PRODUCT_ID_9008, EDL_VENDOR_ID, FIREHOSE_GREETING_MAGIC, is_edl_device(), KNOWN_EDL_PRODUCT_IDS, A52_PATCH0_XML, A52_RAWPROGRAM1_XML (+32 more)

### Community 61 - "brom_serial.rs"
Cohesion: 0.08
Nodes (37): brom_pid_scores_highest_and_sets_brom_mode(), BromSerialCandidate, candidate_from(), da_baud_failed_error(), da_baud_failed_error_reports_revert_and_resync(), DA_BAUD_RATE, DA_CHANGE_BAUD_COMMAND, DA_CHANGE_BAUD_REPLY_TIMEOUT (+29 more)

### Community 62 - "FirehoseSession"
Cohesion: 0.13
Nodes (7): escape_xml_attr(), escape_xml_attr_escapes_ampersand_and_quote(), FirehoseSession, Partition, PartitionChunkReader<'a>, wrap_xml(), wrap_xml_wraps_bare_commands_and_passes_full_documents_through()

### Community 63 - "odin/tests.rs"
Cohesion: 0.07
Nodes (24): parse_download_info(), begin_with_transport_dvif_split_across_reads(), begin_with_transport_keeps_dvif_info(), begin_with_transport_without_dvif_reply_opens_normally(), dump_pit_160b_bytes(), dump_pit_clean_close_leaves_no_warning(), dump_pit_close_failure_records_warning_but_returns_pit(), dump_pit_second_clean_close_clears_previous_warning() (+16 more)

### Community 64 - "post_flash.rs"
Cohesion: 0.09
Nodes (32): CliDeviceState, Offline, Other, Unauthorized, reconnect_offline(), cli_device(), connecting_device_is_seen_and_maps_to_offline_skip_reason(), diagnose_after_flash() (+24 more)

### Community 65 - "device_info/tests.rs"
Cohesion: 0.11
Nodes (33): parse_iphonesubinfo_parcel(), at_query(), at_value(), has_same_software_version(), is_at_error_or_notification(), is_valid_imei(), last_reply_line(), parse_devconinfo() (+25 more)

### Community 66 - "vcom.rs"
Cohesion: 0.09
Nodes (26): append_crc(), crc16_xmodem(), crc16_xmodem_check_value(), CRC_TABLE, data_frame(), data_frame_sequence_and_complement(), DATA_MAGIC, FakeSerial (+18 more)

### Community 67 - "iphone/restore.rs"
Cohesion: 0.11
Nodes (37): args_without_ecid_skip_it(), CRYPTEX_LOG_MARGIN_MIB, cryptex_override_confirmed(), cryptex_real_size_parses_from_log(), CRYPTEX_SIZE_ENV, CRYPTEX_SUGGEST_OFFSET_MIB, erase_args_use_erase_and_no_variant(), idevicerestore_args() (+29 more)

### Community 68 - "panels_apk_manager.rs"
Cohesion: 0.10
Nodes (23): DeviceApp, ApkManagerState, draw_icon_placeholder(), EntryAction, MoveDown, MoveUp, Remove, icon_texture() (+15 more)

### Community 69 - "tested_devices.rs"
Cohesion: 0.12
Nodes (30): catalog_merge_keeps_the_newer_duplicate(), catalog_merges_manual_records_with_embedded_devices(), default_store_path(), embedded_a505g_record_uses_the_stable_frp_method_id(), EMBEDDED_CATALOG, embedded_catalog_contains_the_tested_galaxy_a50(), is_newer_than(), load() (+22 more)

### Community 70 - "samsung/transport.rs"
Cohesion: 0.11
Nodes (21): candidate(), MemStream, ODIN_EMPTY_PACKET_TIMEOUT, select_unique_port_none_with_several(), select_unique_port_none_with_zero(), select_unique_port_one_candidate(), select_unique_samsung_port(), SERIAL_BAUD_RATE (+13 more)

### Community 71 - "file_log.rs"
Cohesion: 0.10
Nodes (25): civil_from_days(), civil_from_days_known_dates(), FILE_LOG, FileLog, flush_global_file_log(), format_timestamp(), format_timestamp_now(), global_log_tail() (+17 more)

### Community 72 - "panels_edl_firehose.rs"
Cohesion: 0.14
Nodes (29): edl_gpt_job(), edl_ramdump_job(), edl_sahara_job(), EdlState, edl_erase_explanation(), edl_erase_job(), edl_program_job(), edl_rawprogram_job() (+21 more)

### Community 73 - "pickers.rs"
Cohesion: 0.13
Nodes (34): AFC_UPLOAD_FILTERS, show_mtk_da(), show_mtk_procedures(), APK_FILTERS, AUTH_FILTERS, BIN_FILTERS, da_file_field(), da_x_file_field() (+26 more)

### Community 74 - "transport_detect.rs"
Cohesion: 0.12
Nodes (30): classify_com_only_is_serial(), classify_com_wins_over_filter(), classify_com_wins_over_lower_filter(), classify_driver(), classify_empty_is_undetermined(), classify_libusb0_lower_filter_is_rusb(), classify_libusb0_upper_filter_is_rusb(), classify_service_match_is_case_insensitive() (+22 more)

### Community 75 - "apps.rs"
Cohesion: 0.10
Nodes (32): app_display_line_shows_name_bundle_and_version(), AppListScope, All, System, User, APPS_LIST_HEADER, args_put_udid_first_and_omit_empty_udid(), install_app_args() (+24 more)

### Community 76 - "parser.rs"
Cohesion: 0.09
Nodes (32): bad_entry_magic_is_rejected(), bad_header_magic_is_rejected(), DA_ENTRY_MAGIC, DA_ENTRY_SIZE_LEGACY, DA_ENTRY_SIZE_XFLASH, da_file_kind_uses_file_id_for_v6(), DA_FILE_MAGIC, DA_MAX_REGIONS (+24 more)

### Community 77 - "build_sahara_packet"
Cohesion: 0.17
Nodes (31): build_sahara_packet(), done_resp_packet(), dump_memory_rejects_wrong_mem_debug_length(), end_of_image_auth_statuses_report_signature_rejection(), end_of_image_status_0x25_is_elf_entry_error_not_auth(), eoi_packet(), execute_rejects_huge_data_length_before_reading(), execute_resp_packet() (+23 more)

### Community 78 - "run_section_action"
Cohesion: 0.18
Nodes (34): apps_ready(), ask(), fastboot_flash_partition(), fastboot_run_script(), iphone_afc_download_action(), iphone_afc_list_app_documents_action(), iphone_afc_list_dir_action(), iphone_afc_make_dir_action() (+26 more)

### Community 79 - "iphone/backup.rs"
Cohesion: 0.12
Nodes (31): args_put_udid_first_and_flags(), backup_dir_for(), backup_info_args(), backup_list_args(), backup_progress_percent(), backup_progress_percent_reads_last_percent(), BACKUP_SUCCESS_MARKER, BackupInfo (+23 more)

### Community 80 - "da/assets.rs"
Cohesion: 0.12
Nodes (30): ABC_SHA256, ASSET_FILES, asset_path(), classify_default_path(), classify_default_path_found_and_missing(), default_da_path(), default_da_path_is_the_mtk_da_v5(), default_da_status() (+22 more)

### Community 81 - "pac.rs"
Cohesion: 0.13
Nodes (30): fdl2_flags(), fdl2_flags_finds_all_four_markers(), Fdl2Flags, fdl_addresses_matches_product_case_insensitively(), fdl_addresses_returns_none_when_product_or_file_missing(), fdl_addresses_sc9863a_from_stock_pac(), fdl_addresses_uses_first_block_of_fdl_and_fdl2(), find() (+22 more)

### Community 82 - "lk_patch.rs"
Cohesion: 0.10
Nodes (22): ambiguous_needle_is_refused(), apply_patches(), apply_replaces_a_unique_needle_and_verifies(), decode_hex(), decode_hex_accepts_both_cases_and_rejects_bad_input(), dry_run_reports_without_writing(), find_needle(), hex_map_builds_a_set_from_the_json_shape() (+14 more)

### Community 83 - "manifest.rs"
Cohesion: 0.11
Nodes (20): bootloaders_dirs(), BOOTLOADERS_FOLDER, list_bootloader_sets(), list_sets_is_empty_without_folder(), load_bootloader_set(), load_missing_set_errors(), verify_bootloader_sets(), attribute() (+12 more)

### Community 84 - "sparse.rs"
Cohesion: 0.14
Nodes (28): crc32_ieee(), crc32_update(), chunks_cover_all_blocks_with_the_right_types(), crc32_chunk_parses_and_expand_verifies_it(), crc32_chunk_with_wrong_value_fails_expand(), expand_reproduces_raw_fill_and_zeros(), expand_sparse_to_writer(), header_parses_and_raw_size_is_blocks_times_block_size() (+20 more)

### Community 85 - "sej.rs"
Cohesion: 0.06
Nodes (24): HACC_ACFG, HACC_ACON, HACC_ACON2, HACC_ACONK, HACC_AES_128, HACC_AES_BK2C, HACC_AES_CBC, HACC_AES_CHG_BO_OFF (+16 more)

### Community 86 - ".new"
Cohesion: 0.17
Nodes (25): erase_fails_verification_when_not_zero(), erase_rejects_critical_partition(), erase_writes_backup_and_spot_checks_zero(), find_partition_errors_when_label_missing(), find_partition_finds_label_and_is_case_insensitive(), nak_packet(), patch_rejects_zero_size_and_overflow(), patch_sends_patch_xml() (+17 more)

### Community 87 - "AtResult"
Cohesion: 0.13
Nodes (25): format_empty_reply_marks_no_bytes(), format_error_reply_shows_fail_and_raw_reply(), format_manual_outcome(), format_ok_reply_shows_status_and_raw_reply(), normalize_accepts_bare_at(), normalize_adds_at_prefix_when_missing(), normalize_command(), normalize_does_not_panic_on_multibyte_input() (+17 more)

### Community 88 - "MtpSession"
Cohesion: 0.11
Nodes (6): mtp_response_name(), MtpDeviceInfo, MtpObject, MtpSession, MtpTransaction, BulkTransport

### Community 89 - "odin_response"
Cohesion: 0.20
Nodes (30): announce_session_total_sent_once_not_per_partition(), begin_with_transport_handshake_proto2(), begin_with_transport_handshake_retries_empty_first_read(), box_at(), erase_and_reboot_real_sends_reboot(), erase_failure_sends_no_reboot(), fake_exclusive_session_with_controls(), fake_session_with_controls() (+22 more)

### Community 90 - "run"
Cohesion: 0.10
Nodes (23): adb_disabled_gate_blocks_run(), adb_disabled_gate_rejects_before_spawning_process(), adb_enabled(), AdbEnabledGuard, DevicePickError, Ambiguous, NotFound, install() (+15 more)

### Community 91 - "SerialTransport"
Cohesion: 0.09
Nodes (7): io_err(), ClosedSerialStream, DropFlagStream, PortStream, SerialStream, SerialTransport, T

### Community 92 - "sej_ext.rs"
Cohesion: 0.17
Nodes (23): build_seccfg_bytes_with_transport(), parse_seccfg_with_transport(), SeccfgLockState, Locked, Unlocked, SeccfgWriteReport, build_seccfg_v3_bytes_with_transport(), parse_seccfg_v3_with_transport() (+15 more)

### Community 93 - "Frp14Guide"
Cohesion: 0.09
Nodes (12): Frp14Guide, Frp14Step, Frp14StepKind, Adb, Diagnostic, Manual, Frp14StepStatus, Done (+4 more)

### Community 94 - "parse_pit"
Cohesion: 0.13
Nodes (30): partition_capacity(), le_u32(), parse_pit(), save_pit_backup_to(), serialize_pit(), a505g_pit_bytes(), a505g_pit_parses_55_entries(), is_userdata_partition_matches_usrdata_alias() (+22 more)

### Community 95 - "main.rs"
Cohesion: 0.11
Nodes (17): format_table(), read_edl_info(), ask_yes_no(), attach_parent_console(), ensure_console(), main(), probe_adb_cli(), probe_da() (+9 more)

### Community 96 - "gpt.rs"
Cohesion: 0.12
Nodes (26): CRC32_TABLE, gpt_bytes_with_one_partition(), GPT_ENTRY_NAME_OFFSET, GPT_ENTRY_NAME_UNITS, GPT_HEADER_SIZE, GPT_MAX_ENTRY_SIZE, GPT_MAX_PARTITIONS, GPT_SECTOR_SIZES (+18 more)

### Community 97 - ".start"
Cohesion: 0.28
Nodes (24): ack_packet(), ack_with_payload_size(), configure_omits_ack_raw_attribute_by_default(), configure_sends_ack_raw_attribute_when_set(), FirehoseConfig, greeting_packet(), peek_is_forbidden_while_vip_is_active(), power_reset_to_edl_and_partial_reset_send_the_right_power_values() (+16 more)

### Community 98 - "wpd_com.rs"
Cohesion: 0.20
Nodes (21): CLSID_PORTABLE_DEVICE, CLSID_PORTABLE_DEVICE_KEY_COLLECTION, CLSID_PORTABLE_DEVICE_MANAGER, CLSID_PORTABLE_DEVICE_VALUES, IID_PORTABLE_DEVICE, IID_PORTABLE_DEVICE_KEY_COLLECTION, IID_PORTABLE_DEVICE_MANAGER, IID_PORTABLE_DEVICE_VALUES (+13 more)

### Community 99 - "huawei/procedures.rs"
Cohesion: 0.16
Nodes (24): BACKUP_DIR, backup_oeminfo(), CRITICAL_PARTITIONS, critical_partitions_cover_boot_and_nvme(), destructive_procedures_require_confirmation_before_device_access(), DowngradeStep, dump_partition(), dump_partition_with_client() (+16 more)

### Community 100 - "pick_device_by_mode"
Cohesion: 0.10
Nodes (28): find_adb(), adb_read_info(), adb_reboot(), apk_install(), device_app_backup(), device_app_uninstall(), device_apps_list(), edl_read_info() (+20 more)

### Community 101 - "samsung.rs"
Cohesion: 0.16
Nodes (24): merge_device_info(), combine_download_info(), combine_samsung_info(), read_at_only_info(), read_odin_info(), read_samsung_device_info(), read_samsung_download_info(), read_samsung_mtp_info() (+16 more)

### Community 102 - "syslog.rs"
Cohesion: 0.10
Nodes (24): DEBUG_LINE, ERROR_LINE, line_matches_text(), line_matches_text_is_case_insensitive_substring(), NO_LEVEL_LINE, NOTICE_LINE, parse_syslog_line(), parse_syslog_line_reads_levels() (+16 more)

### Community 103 - "wpd.rs"
Cohesion: 0.10
Nodes (10): parse_hex_after(), parse_pnp_device_id(), parse_pnp_device_id_lowercase_and_composite(), parse_pnp_device_id_rejects_invalid(), parse_pnp_device_id_samsung(), PnpId, pwstr_to_string(), utf16_lossy_stops_at_nul() (+2 more)

### Community 104 - "spreadtrum/mod.rs"
Cohesion: 0.11
Nodes (13): FDL_DEFAULT_BAUD, is_spreadtrum_device(), is_spreadtrum_download_mode(), MAX_FRAME_SIZE, SPD_BULK_IN_ADDRESS, SPD_BULK_OUT_ADDRESS, SPD_DEFAULT_TIMEOUT, SPD_DIAG_PRODUCT_ID (+5 more)

### Community 105 - "duration"
Cohesion: 0.12
Nodes (9): COMMAND_TIMEOUT, DUMP_CHUNK_SIZE, DUMP_CHUNK_TIMEOUT, FastbootResponse, FastbootStatus, Data, Fail, Okay (+1 more)

### Community 106 - "read_adb_info"
Cohesion: 0.13
Nodes (25): csc_carrier(), detect_root(), fill_adb_info(), november_2026_patch_verdict(), parse_getprop(), patch_date_at_least(), prop(), read_adb_info() (+17 more)

### Community 107 - "da_chain.rs"
Cohesion: 0.16
Nodes (17): SlaFailed, FakeSlaSession, read_sla_key_file(), run_da_chain(), run_da_chain_with_table_sink(), run_sla_step(), sla_challenge_step(), sla_challenge_step_aborts_when_da_rejects_signature() (+9 more)

### Community 108 - "SeccfgV3Attr"
Cohesion: 0.09
Nodes (17): InnerFields, parse_inner_fields(), SeccfgV3Attr, Custom, Default, Lock, MpDefault, Unknown (+9 more)

### Community 109 - "SaharaSession"
Cohesion: 0.15
Nodes (10): dump_memory_requires_memory_debug_mode(), end_of_image_error(), execute_methods_require_command_mode(), parse_debug_region32(), parse_debug_region64(), parse_debug_string(), SaharaDebugRegion, SaharaSession (+2 more)

### Community 110 - "encode_lz4_frame"
Cohesion: 0.16
Nodes (24): decompress_lz4_frame(), parse_lz4_frame_header(), encode_lz4_frame(), encode_lz4_frame_with_block_size(), frame_with_lying_content_size(), lz4_content_size_over_max_bytes_errors(), lz4_decoded_over_max_bytes_without_content_size_errors(), lz4_lying_content_size_larger_errors() (+16 more)

### Community 111 - "GptError"
Cohesion: 0.10
Nodes (22): GptError, BadEntrySize, BadHeaderSize, EntriesOutOfRange, EntryArrayOverflow, GptChecksumMismatch, InvalidSectorSize, NoEntries (+14 more)

### Community 112 - "panels_spd.rs"
Cohesion: 0.19
Nodes (20): parse_u32(), parse_u64(), connect_spd(), launch_erase_job(), launch_write_job(), MAX_SPD_READ_BYTES, require_fdl(), show_erase_confirm_window() (+12 more)

### Community 113 - "MtkDevice"
Cohesion: 0.15
Nodes (17): pick_mtk_catalog_device(), catalog_hw_codes_are_valid_and_cataloged_da_is_known(), EMBEDDED_CATALOG, embedded_catalog_parses_with_all_devices(), embedded_devices(), find_by_hw_code(), find_by_model_code(), lab_devices_have_no_invented_wipe_set() (+9 more)

### Community 114 - "bootloader.rs"
Cohesion: 0.15
Nodes (21): pick_xiaomi_device(), xiaomi_anti_action(), xiaomi_device_info_action(), xiaomi_enter_edl_action(), anti_rollback(), anti_rollback_parses_plain_decimal(), anti_rollback_parses_with_prefix_and_hex(), anti_rollback_returns_none_for_garbage() (+13 more)

### Community 115 - "Section"
Cohesion: 0.11
Nodes (21): adb_fastboot_section_combines_both_protocols(), console_action_count_is_92(), frp_at_action_is_just_frp(), general_holds_devices_info_and_watch(), iphone_holds_info_recovery_restore_and_dfu(), mtk_holds_partition_manager_and_seccfg(), no_console_action_is_in_two_sections(), samsung_holds_mtp_odin_and_frp() (+13 more)

### Community 116 - "scatter.rs"
Cohesion: 0.20
Nodes (24): general_section_has_platform_project_and_storage(), generate_scatter(), header_notes_project_equals_platform(), is_preloader_entry_name(), name_is_lowercased_and_file_name_falls_back_to_img(), pit_is_ufs(), preloader_entry_name_matches_basename(), preloader_goes_first_and_shifts_the_rest() (+16 more)

### Community 117 - "DeviceMode"
Cohesion: 0.09
Nodes (17): DeviceMode, Adb, Brom, DownloadMode, Edl, Fastboot, Hid, IphoneDfu (+9 more)

### Community 118 - "Brand"
Cohesion: 0.13
Nodes (11): Brand, .ALL, Android, brand_badge(), brand_colors_are_distinct(), MediaTek, Qualcomm, Samsung (+3 more)

### Community 119 - "KirinSoc"
Cohesion: 0.09
Nodes (20): KirinSoc, Kirin620, Kirin65x, Kirin710, Kirin710A, Kirin710F, Kirin810, Kirin820 (+12 more)

### Community 120 - "frp14.rs"
Cohesion: 0.09
Nodes (14): ANDROID_14_SDK, ANDROID_15_SDK, CHROME_MAIN_ACTIVITY, FRP14_MAX_ATTEMPTS_PER_DAY, FRP14_NOTES, Frp14AdbReport, Frp14FlagCheck, Frp14Version (+6 more)

### Community 121 - "samsung/mtp.rs"
Cohesion: 0.08
Nodes (20): MTP_CONTAINER_COMMAND, MTP_CONTAINER_DATA, MTP_CONTAINER_RESPONSE, MTP_FORMAT_ASSOCIATION, MTP_FORMAT_UNDEFINED, MTP_OP_CLOSE_SESSION, MTP_OP_DELETE_OBJECT, MTP_OP_GET_DEVICE_INFO (+12 more)

### Community 122 - "create_instance"
Cohesion: 0.16
Nodes (18): check_hr(), client_info(), ComPtr, PortableDeviceValues, ComGuard, create_instance(), format_guid(), format_hresult() (+10 more)

### Community 123 - "build.rs"
Cohesion: 0.15
Nodes (21): download(), EMBEDDED_FILES, embedded_ready(), ensure_libimobiledevice_core(), ensure_mtk_assets(), ensure_platform_tools(), ensure_qualcomm_loaders(), extract() (+13 more)

### Community 124 - "OdinOpener"
Cohesion: 0.18
Nodes (3): ODIN_OPEN_RETRY_DELAY, OdinOpener, find_unique_samsung_serial_port()

### Community 125 - "apk_manager.rs"
Cohesion: 0.13
Nodes (18): check_no_duplicate_basenames(), DEFAULT_LIST_NAME, entry_basename(), extract_entry(), is_safe_entry_name(), MAX_MANIFEST_BYTES, obb_remote_path(), obb_remote_path_keeps_original_name() (+10 more)

### Community 126 - "SeccfgLock"
Cohesion: 0.09
Nodes (13): SeccfgLock, Custom, Default, Lock, MpDefault, Unknown, Unlock, Verified (+5 more)

### Community 127 - "SeccfgMsg"
Cohesion: 0.09
Nodes (23): SeccfgMsg, BackupAbortedFormatNotDetected, BackupAddressNotFound, BackupFailed, BackupReadV3Failed, BackupReadV4Failed, BackupSaved, BackupUnknownFormat (+15 more)

### Community 128 - "MtpReader<'a>"
Cohesion: 0.19
Nodes (4): exact_array(), MtpObjectInfo, MtpReader<'a>, MtpStorage

### Community 129 - "lz4.rs"
Cohesion: 0.13
Nodes (20): is_lz4_frame(), le_u32_at(), le_u64_at(), lz4_compressed_slices(), LZ4_DECODE_BUFFER_SIZE, lz4_frame_info(), LZ4_FRAME_MAGIC, LZ4_FRAME_MIN_HEADER_LEN (+12 more)

### Community 130 - "fake_session_with_replies"
Cohesion: 0.17
Nodes (23): announce_session_total_zero_is_noop(), dump_pit_respects_cancel_before_first_block(), fake_session_with_replies(), flash_300b_replies(), flash_cancel_passes_through_unchanged(), flash_chunk_rejection_names_partial_write(), flash_from_reader_matches_flash_byte_for_byte(), flash_from_reader_rejects_truncated_stream() (+15 more)

### Community 131 - "error_text_color"
Cohesion: 0.25
Nodes (17): row_button(), HuaweiFlashRequest, HuaweiState, progress_sender(), show_downgrade_confirm_window(), show_flash_confirm_window(), show_huawei(), show_oeminfo_restore_confirm_window() (+9 more)

### Community 132 - "models_column.rs"
Cohesion: 0.19
Nodes (19): destinations_without_a_catalog_list_nothing(), embedded_catalogs_parse_and_cover_samsung_and_xiaomi(), empty_models_note(), ModelKind, Mtk, Tested, ModelRow, models_for_destination() (+11 more)

### Community 133 - "TestMethod"
Cohesion: 0.11
Nodes (11): MethodVisitor, renaming_the_label_keeps_the_procedure_identity(), TestMethod, AdbReadInfo, AdbTest, Frp14TalkbackChrome, OdinDumpPit, OdinEraseUserdata (+3 more)

### Community 134 - "identity"
Cohesion: 0.19
Nodes (14): DeviceIdentity, identity(), reselect_follows_adb_to_download_losing_the_serial(), reselect_follows_serialless_device_by_unique_vid(), reselect_follows_the_same_serial(), reselect_gives_up_when_the_device_is_gone(), reselect_gives_up_when_two_serialless_after_reboot(), reselect_gives_up_when_two_serialless_share_vid() (+6 more)

### Community 135 - "steps"
Cohesion: 0.12
Nodes (19): runs-on, steps, jobs, build, test, name, on, pull_request (+11 more)

### Community 136 - "nvme.rs"
Cohesion: 0.18
Nodes (18): fblock_unlocked_from_text(), fblock_unlocked_from_text_patterns(), find_factory_key(), find_factory_key_scans_runs(), HuaweiDeviceInfo, read_device_info(), read_factory_key(), read_nvme_prop() (+10 more)

### Community 137 - "DaExtError"
Cohesion: 0.12
Nodes (13): DaExtError, AckFailed, BinaryMissing, BinaryTooShort, BinaryUnreadable, Channel, InvalidContainer, PatchOutOfBounds (+5 more)

### Community 138 - "le_u32"
Cohesion: 0.17
Nodes (15): extension_from_binary_rejects_unpatched(), has_pointer_table(), le_u32(), patch_pointer_table_writes_at_end(), patch_xflash_pointer_table(), patch_xml_pointer_table(), put_u32(), xflash_pointer_table_round_trip() (+7 more)

### Community 139 - "validate_erase_range"
Cohesion: 0.24
Nodes (20): parse_partition_table(), parse_partition_table_ignores_bytes_after_0x48(), parse_partition_table_reads_names_and_sizes(), PartitionInfo, protocol_message(), table_entry_bytes(), test_partitions(), validate_accepts_range_ending_exactly_at_table_end() (+12 more)

### Community 140 - "settings.rs"
Cohesion: 0.16
Nodes (8): AppSettings, COUNTER, old_settings_default_adb_to_enabled(), SETTINGS_FILE_NAME, settings_missing_or_corrupt_fall_back_to_dark(), settings_path(), settings_round_trip(), test_path()

### Community 141 - "extensions.rs"
Cohesion: 0.17
Nodes (17): EXT_LOAD_ADDRESS, EXT_LOAD_ADDRESS_LOW_MEM, EXT_POINTER_TABLE_MAGIC, EXTLOADER_V5_FILE, EXTLOADER_V6_FILE, patch_da2_with_extloader(), patch_da2_with_extloader_bounds(), put_u32_le() (+9 more)

### Community 142 - "csc_at.rs"
Cohesion: 0.19
Nodes (18): AT_ACTIVATE, AT_CFUN_REBOOT, AT_SWATD_OFF, AT_SWATD_ON, build_csc_sequence(), change_csc_via_at(), CSC_COMMAND_DELAY, CscChangeOutcome (+10 more)

### Community 143 - ".new"
Cohesion: 0.16
Nodes (15): add_entry_dedups_by_canonical_path(), add_entry_rejects_bad_extension_and_duplicates(), add_folder_rejects_missing_dir_and_list(), add_list_rejects_empty_and_duplicate_names(), default_list_cannot_be_removed_or_renamed(), load_adds_default_list_to_old_store_without_touching_the_file(), load_corrupt_file_warns_and_keeps_the_file(), load_from() (+7 more)

### Community 144 - "is_userdata_name"
Cohesion: 0.18
Nodes (17): is_userdata_name(), ask_or_cancel(), console_backup_partition(), console_spot_check(), edl_ramdump(), mtk_da_chain(), mtk_erase_partition(), mtk_list_partitions() (+9 more)

### Community 145 - "dfu.rs"
Cohesion: 0.18
Nodes (16): dfu_query(), exit_recovery(), run_irecovery(), dfu_entry_steps(), dfu_steps_differ_by_home_button_and_mention_black_screen(), DfuQuery, irecovery_args(), irecovery_args_for_each_command() (+8 more)

### Community 146 - "AssetVerificationReport"
Cohesion: 0.16
Nodes (9): AssetCheck, AssetStatus, HashMismatch, Missing, Ok, ReadError, SizeMismatch, AssetVerificationReport (+1 more)

### Community 147 - "FlashKind"
Cohesion: 0.13
Nodes (14): storage_name(), storage_type_code(), storage_type_codes_match_penumbra(), xflash_da_ctx_for_hw_code_resolves_sej_base(), FlashKind, Emmc, Nand, Nor (+6 more)

### Community 148 - "SejParams"
Cohesion: 0.12
Nodes (12): sej_params_defaults_match_penumbra(), SejKeyId, CustomKey, HwKey, HwWrappedKey, RidKey, SwKey, SejKeySize (+4 more)

### Community 149 - "OdinTransport"
Cohesion: 0.12
Nodes (3): OdinTransport, serial_write_empty_is_noop(), StubTransport

### Community 150 - "detect.rs"
Cohesion: 0.18
Nodes (11): com1_port(), FASTBOOT_PRODUCT_ID, FASTBOOT_VENDOR_ID, find_fastboot_device(), is_com1_port(), is_com1_port_matches_vid_pid(), is_fastboot_device(), list_com1_ports() (+3 more)

### Community 151 - "AdbRebootMode"
Cohesion: 0.12
Nodes (14): AdbRebootMode, .ALL, Bootloader, Download, PowerOff, Recovery, System, fastboot_devices() (+6 more)

### Community 153 - "MtkAsset"
Cohesion: 0.13
Nodes (15): asset_dirs(), MtkAsset, BromDefuse, DaV5, DaV6, DaX, DaXml, ExtloaderV5 (+7 more)

### Community 154 - "ChainOut"
Cohesion: 0.16
Nodes (13): GptPartition, PmtPartition, PmtReadFailed, XFlashShutdownFailed, ChainOut, MtkTableKind, Gpt, Pmt (+5 more)

### Community 155 - "port_wait.rs"
Cohesion: 0.19
Nodes (13): com_port(), DEFAULT_PORT_WAIT_TIMEOUT, PORT_WAIT_POLL_INTERVAL, Serial, Usb, wait_for(), wait_for_cancel_returns_none(), wait_for_finds_item_on_later_scan() (+5 more)

### Community 156 - "logos.rs"
Cohesion: 0.21
Nodes (10): BRAND_BUTTON_SIZE, brand_image_rect(), brand_image_rect_stays_inside_the_button(), corrupt_logo_bytes_decode_to_none(), decode_logo(), decode_preserves_pixel_colors(), every_embedded_logo_decodes(), fit_inside() (+2 more)

### Community 157 - "panels_tested_devices.rs"
Cohesion: 0.20
Nodes (13): TestOutcome, Failed, Inconclusive, Partial, Passed, detail_row(), device(), method_panel() (+5 more)

### Community 158 - "crash.rs"
Cohesion: 0.25
Nodes (12): download_crash_reports(), crash_report_args(), crash_report_args_use_safe_defaults(), CrashOptions, CrashReport, is_crash_file(), list_crash_files(), list_crash_files_empty_without_directory() (+4 more)

### Community 159 - "send_auth_step"
Cohesion: 0.21
Nodes (13): SendAuthFailed, TargetConfigFailed, FakeAuthSession, run_auth_step(), send_auth_step(), send_auth_step_aborts_when_auth_file_unreadable(), send_auth_step_aborts_when_brom_rejects_auth(), send_auth_step_sends_auth_when_daa_active() (+5 more)

### Community 160 - ".from_transport"
Cohesion: 0.18
Nodes (12): chip_id_requires_command_mode(), chip_id_v2_reads_hw_id(), chip_id_v3_parses_msm_oem_and_model(), ChipId, hello_handshake_detects_firehose_greeting_and_pushes_back(), hello_handshake_parses_hello_and_replies_hello_resp(), hello_handshake_rejects_unknown_mode(), hello_handshake_rejects_wrong_command() (+4 more)

### Community 161 - "ManualFrpReport"
Cohesion: 0.17
Nodes (8): finish_manual_frp_bypass(), manual_bypass_reads_device_info_before_reboot(), manual_bypass_still_reboots_when_device_info_read_fails(), manual_report_preserves_reboot_error_and_does_not_claim_reboot(), manual_report_states_bypass_is_unverified_and_account_removal_comes_first(), ManualFrpReport, RecordingShell, ShellStepResult

### Community 163 - "ApkEntry"
Cohesion: 0.16
Nodes (12): ApkEntry, ApkKind, Apk, Xapk, install_apk(), install_entry(), install_entry_rejects_empty_serial(), install_list() (+4 more)

### Community 164 - "open_adb_shell"
Cohesion: 0.19
Nodes (9): CliShell, devices(), getprop(), shell(), shell_with_timeout(), start_server(), open_adb_shell(), OpenedAdbShell (+1 more)

### Community 165 - "modes.rs"
Cohesion: 0.17
Nodes (14): any_other_apple_pid_is_normal(), APPLE_VENDOR_ID, DFU_PRODUCT_ID, IphoneMode, Dfu, Normal, Recovery, Unknown (+6 more)

### Community 166 - "DaFile"
Cohesion: 0.30
Nodes (5): da1_is_region_1_even_when_entry_region_index_is_0(), DaEntry, DaFile, DaRegion, real_da_files_parse_when_dir_given()

### Community 167 - "types.rs"
Cohesion: 0.19
Nodes (7): device_info_from_fields_fills_banner_props(), DeviceInfo, .FIELDS, flash_progress_defaults_to_phase_one(), FlashProgress, or_unknown(), summary_lines_match_miasst_order()

### Community 168 - "read_mtp_info"
Cohesion: 0.26
Nodes (8): DeviceInfo, finish(), take_extra(), take_extra_or_warn(), take_field(), warn_on_close_error(), read_mtp_info(), close_error_is_a_warning_not_a_silent_success()

### Community 169 - "FlashInfo"
Cohesion: 0.27
Nodes (8): human_size(), human_size_matches_tool_units(), cid_gx6bab(), display_shows_cid_and_product(), display_without_cid_omits_cid_and_product(), emmc_info(), FlashInfo, product_name_needs_printable_ascii()

### Community 170 - "ramdump.rs"
Cohesion: 0.19
Nodes (12): dump_memory_to_dir_writes_one_file_per_region(), mem_debug64_packet(), packet(), region64_entry(), SAHARA_DEBUG_REGION64_SIZE, SAHARA_MEM_DEBUG64_CMD, SaharaHello, SaharaMode (+4 more)

### Community 171 - "EnableAdbReport"
Cohesion: 0.21
Nodes (8): EnableAdbReport, EnableAdbRoundsReport, ok_round(), rapid_rounds_stop_at_cap_when_adb_never_appears(), rapid_rounds_stop_on_non_transport_error_without_transport_flag(), rapid_rounds_stop_on_transport_failure(), rapid_rounds_stop_when_adb_appears(), run_enable_adb_rounds()

### Community 172 - "rescue_wpd_info"
Cohesion: 0.25
Nodes (13): rescue_falls_back_when_serial_match_read_fails(), rescue_matches_reported_serial_on_composite(), rescue_prefers_serial_match_over_first(), rescue_returns_none_without_wpd(), rescue_serial_without_match_returns_first_readable(), rescue_skips_wrong_vid_pid_and_failed_reads(), rescue_two_composites(), rescue_two_devices() (+5 more)

### Community 173 - "select.rs"
Cohesion: 0.29
Nodes (11): asset_entry_for_rel(), da_bin_extension_is_case_insensitive(), DaSelection, hint_with_entry_wins(), hint_without_entry_falls_back_or_errors(), is_da_bin_file(), load_da_with_entry(), real_oppo_hint_falls_back_to_v5() (+3 more)

### Community 174 - "failure_report.rs"
Cohesion: 0.32
Nodes (12): EPOCH, error_newlines_are_flattened_to_one_line(), FailureReport, format_failure_report(), full_report(), full_report_contains_step_time_ids_soc_and_error(), missing_data_is_omitted_not_invented(), partial_data_keeps_only_what_is_known() (+4 more)

### Community 175 - "huawei_log"
Cohesion: 0.21
Nodes (13): huawei_backup_oeminfo(), huawei_confirm(), huawei_dump_partition(), huawei_enable_downgrade(), huawei_flash_partition(), huawei_list_partitions(), huawei_log(), huawei_permanent_unlock() (+5 more)

### Community 176 - "chips.rs"
Cohesion: 0.27
Nodes (10): CHIP_DA_TABLE, chip_for_brom_hw_code(), ChipDa, dacode_for_brom_hw_code(), DaMode, damode_for_brom_hw_code(), Legacy, XFlash (+2 more)

### Community 177 - "chip.rs"
Cohesion: 0.24
Nodes (12): ChipFamily, Sc6531E, Sc653x, Ums9117, Unknown, family_for_chip_id(), family_masks_match_spd_dump(), fw_address() (+4 more)

### Community 178 - "dhtb.rs"
Cohesion: 0.27
Nodes (10): DHTB_HEADER_SIZE, DHTB_MAGIC, DhtbHeader, header_bytes(), header_without_signature_block_has_no_signature(), invalid_signature_block_is_ignored(), parse_dhtb_header(), parses_header_and_signature() (+2 more)

### Community 179 - "ApkManagerStore"
Cohesion: 0.26
Nodes (6): ApkList, ApkManagerStore, load(), save(), store_path(), save_apk_store()

### Community 180 - "NavDestination"
Cohesion: 0.17
Nodes (12): NavDestination, AdbFastboot, .ALL, Huawei, Iphone, Mtk, Portada, QualcommEdl (+4 more)

### Community 181 - "XFlashExtension"
Cohesion: 0.27
Nodes (4): load_from_file_missing_names_the_file(), xflash_da_ctx_to_bytes_order(), XFlashDaCtx, XFlashExtension

### Community 182 - "test_dir"
Cohesion: 0.38
Nodes (11): parse_xapk(), parse_xapk_finds_base_splits_and_obbs(), parse_xapk_rejects_ambiguous_base(), parse_xapk_rejects_duplicate_basename(), parse_xapk_rejects_missing_declared_split(), parse_xapk_rejects_missing_manifest(), parse_xapk_rejects_unsafe_entry(), parse_xapk_single_apk_is_the_base() (+3 more)

### Community 183 - "XmlExtension"
Cohesion: 0.29
Nodes (3): xml_da_ctx_args_format(), XmlDaCtx, XmlExtension

### Community 184 - ".add_entry"
Cohesion: 0.27
Nodes (6): add_folder_adds_apks_recursively_with_counts(), collect_folder_files(), dedup_key(), FolderAddSummary, move_and_remove_entry(), new_store_has_default_all_list()

### Community 185 - "SharedStream"
Cohesion: 0.20
Nodes (6): Read, build_request_box(), erase_userdata_request_box(), framing_serial_matches_request_box(), request_box_truncates_int_data_at_nine(), SharedStream

### Community 186 - "qualcomm/transport.rs"
Cohesion: 0.24
Nodes (8): EDL_WRITE_CHUNK, EDL_WRITE_TIMEOUT, ZLP_DRAIN_TIMEOUT, u16_le(), u16_le_reads_little_endian_at_any_offset(), u32_le(), u32_le_reads_little_endian_at_any_offset(), u64_le_reads_little_endian()

### Community 187 - "WpdInfoField"
Cohesion: 0.22
Nodes (9): set_info_field(), set_info_field_sets_each_field(), WPD_INFO_KEYS, WpdInfoField, FirmwareVersion, FriendlyName, Manufacturer, Model (+1 more)

### Community 188 - "read_mtk_info"
Cohesion: 0.43
Nodes (5): note_error(), fill_from_chip_info(), read_mtk_info(), read_mtk_info_builds_device_info_block(), read_mtk_info_falls_back_to_individual_calls()

### Community 189 - "open_console_firehose"
Cohesion: 0.29
Nodes (8): edl_console_backup_line(), edl_erase_named(), edl_program_partition(), edl_read_gpt(), edl_read_partition(), edl_wipe_data(), edl_wipe_frp(), open_console_firehose()

### Community 190 - "Frp14AttemptLog"
Cohesion: 0.36
Nodes (4): run(), run_section(), current_day(), Frp14AttemptLog

### Community 191 - "download_brom_switch.rs"
Cohesion: 0.50
Nodes (7): brom_to_normal_is_fully_covered(), brom_to_normal_steps(), download_to_brom_marks_the_jump_as_the_only_gap(), download_to_brom_steps(), format_marks_unavailable_steps_instead_of_hiding_them(), format_steps(), ModeSwitchStep

### Community 193 - "TransportKind"
Cohesion: 0.32
Nodes (3): TransportKind, Mtp, Odin

### Community 194 - "updates"
Cohesion: 0.29
Nodes (6): interval, updates, directory, package-ecosystem, schedule, version

### Community 195 - "find_installed_adb"
Cohesion: 0.29
Nodes (6): adb_exe_name(), AdbLocation, AdbSource, Bundled, Installed, find_installed_adb()

### Community 196 - "logos_data.rs"
Cohesion: 0.29
Nodes (6): ANDROID_PNG, MEDIATEK_PNG, QUALCOMM_PNG, SAMSUNG_PNG, UNISOC_PNG, XIAOMI_PNG

### Community 197 - "LegacyUsbSpeed"
Cohesion: 0.33
Nodes (4): LegacyUsbSpeed, FullSpeed, HighSpeed, UltraHighSpeed

### Community 198 - "SparseChunkType"
Cohesion: 0.29
Nodes (6): SparseChunk, SparseChunkType, Crc32, DontCare, Fill, Raw

### Community 200 - ".from"
Cohesion: 0.29
Nodes (5): channel_error_cancelled_still_maps_to_protocol(), channel_error_wrong_mode_maps_to_wrong_stage(), Transfer, Usb, WrongStage

### Community 202 - "install_xapk"
Cohesion: 0.40
Nodes (3): install_xapk(), temp_dir_guards_have_unique_paths(), TempDirGuard

### Community 203 - "sahara_status.rs"
Cohesion: 0.53
Nodes (5): image_id_names_cover_the_firehose_ids(), sahara_image_id_name(), sahara_status_description(), status_table_covers_every_nak_code(), status_table_matches_the_auth_codes_sahara_rs_already_uses()

### Community 204 - "SpdStage"
Cohesion: 0.40
Nodes (4): SpdStage, BootRom, Fdl1, Fdl2

### Community 205 - "StepState"
Cohesion: 0.50
Nodes (4): StepState, Current, Done, Pending

### Community 206 - "dump_memory_64bit_reads_table_and_regions_then_resets"
Cohesion: 0.67
Nodes (4): dump_memory_64bit_reads_table_and_regions_then_resets(), dump_memory_rejects_unsafe_filename(), mem_debug64_packet(), region64_entry()

### Community 209 - "ChainStart"
Cohesion: 0.67
Nodes (3): ChainStart, Fresh, Preconnected

## Knowledge Gaps
- **590 isolated node(s):** `Auto`, `SingleImage`, `Tar`, `Ap`, `Bl` (+585 more)
  These have ≤1 connection - possible missing edges. (Counts symbols only; 1792 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **13 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `ChannelError` connect `ChannelError` to `mtk/mod.rs`, `send_line`, `OdinSession`, `sideload.rs`, `da/backup.rs`, `DaSession`, `panels_miassistant.rs`, `pathbuf`, `legacy.rs`, `xflash.rs`, `odin/mod.rs`, `seccfg.rs`, `iphone/cli.rs`, `UsbDevice`, `patch_misc.rs`, `sahara.rs`, `xml.rs`, `mtk/procedures.rs`, `PmtTable`, `vip.rs`, `BulkChannel`, `XFlashSession`, `adb.rs`, `device_apps.rs`, `firehose.rs`, `BromSerialSession`, `SeccfgV3Error`, `seccfg_v3.rs`, `menu.rs`, `sync.rs`, `script.rs`, `frp/mod.rs`, `SpdError`, `diagnostics.rs`, `adb/cli.rs`, `afc.rs`, `MiAssistantError`, `super`, `pit_alias.rs`, `FastbootCli`, `cancel_requested`, `SeccfgAlgo`, `brom_serial.rs`, `FirehoseSession`, `post_flash.rs`, `device_info/tests.rs`, `vcom.rs`, `samsung/transport.rs`, `transport_detect.rs`, `apps.rs`, `parser.rs`, `build_sahara_packet`, `iphone/backup.rs`, `sej.rs`, `.new`, `AtResult`, `MtpSession`, `run`, `SerialTransport`, `sej_ext.rs`, `parse_pit`, `main.rs`, `gpt.rs`, `.start`, `huawei/procedures.rs`, `pick_device_by_mode`, `samsung.rs`, `wpd.rs`, `duration`, `read_adb_info`, `da_chain.rs`, `SaharaSession`, `encode_lz4_frame`, `bootloader.rs`, `frp14.rs`, `samsung/mtp.rs`, `create_instance`, `OdinOpener`, `MtpReader<'a>`, `lz4.rs`, `nvme.rs`, `DaExtError`, `extensions.rs`, `csc_at.rs`, `is_userdata_name`, `dfu.rs`, `OdinTransport`, `detect.rs`, `AdbRebootMode`, `SerialChannel`, `ChainOut`, `crash.rs`, `send_auth_step`, `.from_transport`, `ManualFrpReport`, `FrpAtSession`, `open_adb_shell`, `types.rs`, `read_mtp_info`, `ramdump.rs`, `EnableAdbReport`, `rescue_wpd_info`, `qualcomm/transport.rs`, `read_mtk_info`, `TransportKind`, `LegacyUsbSpeed`, `FakeEdlTransport`, `.from`, `read_spd_info`, `find_first_edl_device_info`?**
  _High betweenness centrality (0.270) - this node is a cross-community bridge._
- **Are the 4 inferred relationships involving `ChannelError` (e.g. with `GptReadEvent` and `read_gpt_table_with_reader()`) actually correct?**
  _`ChannelError` has 4 INFERRED edges - model-reasoned connections that need verification._
- **What connects `Auto`, `SingleImage`, `Tar` to the rest of the system?**
  _590 weakly-connected nodes found - possible missing edges._
- **Should `app.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.03120978120978121 - nodes in this community are weakly interconnected._
- **Why does `DeviceMode` connect `DeviceMode` to `app.rs`, `mtk/mod.rs`, `send_line`, `ChannelError`, `GuiApp`, `panels_samsung.rs`, `UsbDevice`, `BulkChannel`, `panels_devices.rs`, `GptTable`, `read_mtp_info`, `BromSerialSession`, `menu.rs`, `usb_monitor.rs`, `FastbootCli`, `qualcomm/mod.rs`, `brom_serial.rs`, `device_info/tests.rs`, `panels_apk_manager.rs`, `panels_edl_firehose.rs`, `read_spd_info`, `run`, `main.rs`, `pick_device_by_mode`, `samsung.rs`, `duration`, `read_adb_info`, `panels_spd.rs`, `bootloader.rs`, `samsung/mtp.rs`, `OdinOpener`?**
  _High betweenness centrality (0.026) - this node is a cross-community bridge._
- **Are the 93 inferred relationships involving `send_line()` (e.g. with `show_apk_manager()` and `launch_backup_job()`) actually correct?**
  _`send_line()` has 93 INFERRED edges - model-reasoned connections that need verification._
- **Should `mtk/mod.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.031387762299418094 - nodes in this community are weakly interconnected._