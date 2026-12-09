use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use organicursos::db::Database;
use organicursos::export::{export_backup_package, import_backup_package};
use organicursos::indexing::service::index_library;
use organicursos::media::tools::MediaToolchain;
use organicursos::models::{BookmarkMutationInput, NoteMutationInput, SaveProgressInput, SearchFilters, SearchInput};
use organicursos::search::run_hybrid_search;
use organicursos::storage::AppPaths;
use organicursos::sync::{
    course_vault_file, library_vault_file, reconcile_external_drives, write_library_vault_to_disk,
};
use tempfile::tempdir;

fn empty_toolchain() -> MediaToolchain {
    MediaToolchain {
        ffmpeg: None,
        ffprobe: None,
        mpv: None,
    }
}

fn create_sample_course_tree(library_root: &Path) {
    let course_dir = library_root.join("01_Curso_Rust_Avanzado");
    let mod1 = course_dir.join("Modulo 01 - Fundamentos");
    let mod2 = course_dir.join("Modulo 02 - Concurrencia");
    fs::create_dir_all(&mod1).unwrap();
    fs::create_dir_all(&mod2).unwrap();

    // Distinct payloads so each file gets a unique Blake3 content fingerprint
    fs::write(mod1.join("1-introduccion.mp4"), vec![11u8; 4096]).unwrap();
    fs::write(mod1.join("2-variables_y_ownership.mp4"), vec![22u8; 8192]).unwrap();
    fs::write(
        mod1.join("2-variables_y_ownership.vtt"),
        "WEBVTT\n\n00:00:01.000 --> 00:00:05.000\nExplicamos ownership y borrowing en Rust con ejemplos practicos.\n",
    )
    .unwrap();
    fs::write(mod1.join("10-proyecto_final_mod1.mp4"), vec![33u8; 6144]).unwrap();
    fs::write(mod2.join("1-async_await_en_rust.mp4"), vec![44u8; 10240]).unwrap();
    fs::write(
        mod2.join("guia_async.txt"),
        "Guia practica de async await, futures y canales mpsc en Rust multiplataforma.",
    )
    .unwrap();
}

#[test]
fn external_drive_relink_cross_machine_restore_and_bidirectional_sync() {
    let workspace = tempdir().unwrap();

    // Simulated External HDD originally mounted at `mount_drive_e/MisCursos`
    let mount_e = workspace.path().join("mount_drive_e");
    let lib_on_e = mount_e.join("MisCursos");
    create_sample_course_tree(&lib_on_e);

    // --- MACHINE A (e.g. Linux desktop) ---
    let db_a = Database::open(AppPaths::from_custom_root(&workspace.path().join("machine_a")).unwrap()).unwrap();
    let tc = empty_toolchain();
    let summary_a = index_library(&db_a, &tc, lib_on_e.to_str().unwrap(), "job-a1").unwrap();
    assert_eq!(summary_a.courses_indexed, 1);
    assert_eq!(summary_a.lessons_indexed, 4);

    // Verify natural sorting: 1-intro, 2-variables, 10-proyecto, 1-async
    let courses_a = db_a.list_courses().unwrap();
    assert_eq!(courses_a.len(), 1);
    let course_detail_a = db_a.get_course_detail(courses_a[0].id).unwrap();
    let mod1_lessons = &course_detail_a.sections[0].lessons;
    assert_eq!(mod1_lessons.len(), 3);
    assert!(mod1_lessons[0].relative_path.contains("1-introduccion"));
    assert!(mod1_lessons[1].relative_path.contains("2-variables"));
    assert!(mod1_lessons[2].relative_path.contains("10-proyecto"));

    // Watch Chapter 2 up to 08:42 (522s) at 1.25x speed, add note + bookmark + favorite
    let lesson2_id = mod1_lessons[1].id;
    let course_id_a = course_detail_a.card.id;
    db_a.toggle_course_favorite(course_id_a, true).unwrap();
    db_a.save_progress(SaveProgressInput {
        lesson_id: lesson2_id,
        current_time_seconds: 522,
        speed: 1.25,
        volume: 0.85,
        completed: false,
        capture_watch_history: true,
    })
    .unwrap();
    db_a.create_or_update_note(NoteMutationInput {
        note_id: None,
        course_id: Some(course_id_a),
        lesson_id: Some(lesson2_id),
        timestamp_seconds: Some(300),
        body: "Nota en Maquina A: recordar reglas de borrowing".to_string(),
    })
    .unwrap();
    db_a.create_bookmark(BookmarkMutationInput {
        lesson_id: lesson2_id,
        timestamp_seconds: 520,
        label: Some("Punto clave ownership".to_string()),
    })
    .unwrap();

    // Flush portable vault onto the external drive
    assert!(write_library_vault_to_disk(&db_a, summary_a.library_id).unwrap());
    assert!(library_vault_file(&lib_on_e).is_file());
    assert!(course_vault_file(&lib_on_e.join("01_Curso_Rust_Avanzado")).is_file());

    // Verify Hybrid Search finds our subtitle & note text
    let search_hits = run_hybrid_search(
        &db_a,
        &SearchInput {
            query: "async await ownership".to_string(),
            limit: Some(10),
            filters: SearchFilters::default(),
        },
    )
    .unwrap();
    assert!(!search_hits.is_empty());

    // --- SIMULATE UNPLUGGING HDD AND REMOUNTING AT A COMPLETELY DIFFERENT PATH (`mount_drive_f`) ---
    let mount_f = workspace.path().join("mount_drive_f");
    let lib_on_f = mount_f.join("MisCursos");
    fs::create_dir_all(&mount_f).unwrap();
    fs::rename(&lib_on_e, &lib_on_f).unwrap();

    // Confirm Machine A sees the old path as disconnected
    let libs_before = db_a.list_libraries().unwrap();
    assert!(!libs_before[0].is_available);

    // Run automatic external drive reconciliation on Machine A
    let relink_report = reconcile_external_drives(&db_a, Some(&[mount_f.clone()])).unwrap();
    assert_eq!(relink_report.relinked_libraries.len(), 1);
    let libs_after = db_a.list_libraries().unwrap();
    assert!(libs_after[0].is_available);
    assert_eq!(libs_after[0].root_path, lib_on_f.to_string_lossy());

    // Confirm last session is immediately available at the exact saved second (522s, 1.25x)!
    let last_a = db_a.get_last_session().unwrap().expect("last session");
    assert!(last_a.is_available);
    assert_eq!(last_a.current_time_seconds, 522);
    assert!((last_a.speed - 1.25).abs() < 0.01);

    // Confirm subtitle_path was ALSO automatically remapped to the new mount point!
    let relinked_l2 = db_a.get_lesson_player_payload(lesson2_id).unwrap();
    let relinked_sub = relinked_l2.lesson.subtitle_path.expect("remapped subtitle");
    assert!(relinked_sub.contains("mount_drive_f"));
    assert!(Path::new(&relinked_sub).is_file());

    // --- MACHINE B (e.g. Brand new Windows/macOS laptop with EMPTY SQLite DB!) ---
    let db_b = Database::open(AppPaths::from_custom_root(&workspace.path().join("machine_b")).unwrap()).unwrap();

    // Machine B discovers the portable vault on the plugged-in external drive!
    let discovery_b = reconcile_external_drives(&db_b, Some(&[mount_f.clone()])).unwrap();
    assert_eq!(discovery_b.discovered_new_vaults.len(), 1);
    assert_eq!(discovery_b.discovered_new_vaults[0].last_time_seconds, Some(522));

    // User imports that drive folder on Machine B -> ALL progress, notes, bookmarks, favorite & last chapter restore!
    let summary_b = index_library(&db_b, &tc, lib_on_f.to_str().unwrap(), "job-b1").unwrap();
    assert!(summary_b.restored_progress_lessons >= 1);

    let last_b = db_b.get_last_session().unwrap().expect("restored last session on Machine B");
    assert!(last_b.is_available);
    assert_eq!(last_b.current_time_seconds, 522);
    assert!((last_b.speed - 1.25).abs() < 0.01);

    let course_b = db_b.get_course_detail(db_b.list_courses().unwrap()[0].id).unwrap();
    assert!(course_b.card.is_favorite);
    let restored_l2_id = last_b.lesson_id.unwrap();
    let payload_b = db_b.get_lesson_player_payload(restored_l2_id).unwrap();
    assert_eq!(payload_b.lesson.progress_seconds, 522);
    assert_eq!(payload_b.notes.len(), 1);
    assert!(payload_b.notes[0].body.contains("Maquina A"));
    assert_eq!(payload_b.bookmarks.len(), 1);
    assert_eq!(payload_b.bookmarks[0].timestamp_seconds, 520);

    // --- BIDIRECTIONAL SYNC: Watch Chapter 4 on Machine B, then plug HDD back into Machine A! ---
    thread::sleep(Duration::from_millis(1100));
    let lesson4_b = course_b.sections[1].lessons[0].id;
    db_b.save_progress(SaveProgressInput {
        lesson_id: lesson4_b,
        current_time_seconds: 735,
        speed: 1.5,
        volume: 0.9,
        completed: false,
        capture_watch_history: true,
    })
    .unwrap();
    db_b.create_or_update_note(NoteMutationInput {
        note_id: None,
        course_id: Some(course_b.card.id),
        lesson_id: Some(restored_l2_id),
        timestamp_seconds: Some(410),
        body: "Nota agregada en Maquina B".to_string(),
    })
    .unwrap();
    assert!(write_library_vault_to_disk(&db_b, summary_b.library_id).unwrap());

    // Plug drive back into Machine A and reconcile
    let report_back = reconcile_external_drives(&db_a, Some(&[mount_f.clone()])).unwrap();
    assert!(report_back.restored_lessons >= 1);
    let updated_last_a = db_a.get_last_session().unwrap().unwrap();
    assert_eq!(updated_last_a.current_time_seconds, 735);
    assert!((updated_last_a.speed - 1.5).abs() < 0.01);
    assert!(updated_last_a.lesson_rel_path.unwrap().contains("async_await"));

    // Both Machine A's note AND Machine B's note survived the merge!
    let l2_after_merge = db_a.get_lesson_player_payload(lesson2_id).unwrap();
    assert_eq!(l2_after_merge.notes.len(), 2);

    // --- SINGLE COURSE COPY TO ANOTHER USB STICK ---
    let usb_single = workspace.path().join("usb_solo_curso");
    let single_course_dir = usb_single.join("01_Curso_Rust_Avanzado");
    copy_dir_all(&lib_on_f.join("01_Curso_Rust_Avanzado"), &single_course_dir);

    let db_c = Database::open(AppPaths::from_custom_root(&workspace.path().join("machine_c")).unwrap()).unwrap();
    let summary_c = index_library(&db_c, &tc, single_course_dir.to_str().unwrap(), "job-c1").unwrap();
    assert!(summary_c.restored_progress_lessons >= 2);
    let last_c = db_c.get_last_session().unwrap().expect("single-course vault restored");
    assert_eq!(last_c.current_time_seconds, 735);

    // --- RENAME A VIDEO FILE AND VERIFY FINGERPRINT RELINKING PRESERVES PROGRESS ---
    let old_video = lib_on_f.join("01_Curso_Rust_Avanzado/Modulo 01 - Fundamentos/2-variables_y_ownership.mp4");
    let renamed_video = lib_on_f.join("01_Curso_Rust_Avanzado/Modulo 01 - Fundamentos/02_RENOMBRADO_ownership.mp4");
    fs::rename(&old_video, &renamed_video).unwrap();
    let reindex_a = index_library(&db_a, &tc, lib_on_f.to_str().unwrap(), "job-a2").unwrap();
    assert!(reindex_a.relinked_by_fingerprint >= 1);
    let payload_after_rename = db_a.get_lesson_player_payload(lesson2_id).unwrap();
    assert_eq!(payload_after_rename.lesson.progress_seconds, 522);
    assert!(payload_after_rename.lesson.absolute_path.contains("02_RENOMBRADO_ownership.mp4"));
    assert_eq!(payload_after_rename.notes.len(), 2);

    // --- .organi BACKUP EXPORT & IMPORT ---
    let backup_file = workspace.path().join("respaldo-test.organi");
    let written = export_backup_package(&db_a, &backup_file).unwrap();
    assert!(written > 0);
    let db_d = Database::open(AppPaths::from_custom_root(&workspace.path().join("machine_d")).unwrap()).unwrap();
    import_backup_package(&db_d, &backup_file).unwrap();
    assert_eq!(db_d.list_courses().unwrap().len(), 1);
    let last_d = db_d.get_last_session().unwrap().unwrap();
    assert_eq!(last_d.current_time_seconds, 735);
}

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}
