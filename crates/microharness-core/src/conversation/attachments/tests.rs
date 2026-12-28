//! `/attachments`: the listing, drop, shrink (with a stand-in sips, and the
//! real one on the host), restore, the header reader and the refusal hint.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use microprotocol::entry::Body;

use super::*;
use crate::ui::slash_commands::tests::{run, session, start_at, Fx, STAMP_A};

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    b.extend(w.to_be_bytes());
    b.extend(h.to_be_bytes());
    b.extend([8, 6, 0, 0, 0]);
    b
}

fn jpeg(w: u16, h: u16) -> Vec<u8> {
    let mut b = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xc2, 0x00, 0x11, 0x08];
    b.extend(h.to_be_bytes());
    b.extend(w.to_be_bytes());
    b.extend([3, 1, 0x22, 0]);
    b
}

/// a conversation whose segment holds a tool result per name list
fn world(results: &[(&str, &[&str])]) -> (Fx, PathBuf) {
    let fx = Fx::new();
    let conversation = fx.convos().join(STAMP_A);
    start_at(&conversation);
    for (i, (tool, names)) in results.iter().enumerate() {
        record::record(&Body::ToolResult { call_id: format!("c{i}"), tool: (*tool).into(), ok: true, content: "x".into(),
                                           attachments: names.iter().map(|n| n.to_string()).collect(), show: None,
                                           direct: false });
    }
    let dir = conversation.join("attachments");
    std::fs::create_dir_all(&dir).unwrap();
    (fx, dir)
}

fn listing() -> String {
    run("/attachments", &mut session()).1
}

/// a stand-in sips: `script` runs with sips's arguments (-Z 2000 <file>)
fn fake_sips(fx: &Fx, script: &str) {
    let path = fx.env.root.join("sips");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    *SIPS_OVERRIDE.lock().unwrap() = Some(path);
}

/// the stand-in sips that writes a 2000×1500 PNG header over the file it is given, when asked for 2000 px
const FIT_TO_2000: &str = r"[ $1 = -Z ] && [ $2 = 2000 ] && printf '\211PNG\r\n\032\n\0\0\0\rIHDR\0\0\007\320\0\0\005\334' > $3";

fn size_of(path: &Path) -> Option<(&'static str, u32, u32)> {
    image_size(&std::fs::read(path).unwrap())
}

#[test]
fn image_sizes_come_from_the_headers() {
    assert_eq!(image_size(&png(4032, 3024)), Some(("PNG", 4032, 3024)));
    assert_eq!(image_size(&jpeg(4000, 3000)), Some(("JPEG", 4000, 3000)));
    let mut gif = b"GIF89a".to_vec();
    gif.extend([0x40, 0x01, 0xf0, 0x00]);
    assert_eq!(image_size(&gif), Some(("GIF", 320, 240)));
    let mut webp = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0".to_vec();
    webp.extend([0x3f, 0x1f, 0x00, 0xbf, 0x0b, 0x00]); // 8000 - 1, 3008 - 1
    assert_eq!(image_size(&webp), Some(("WebP", 8000, 3008)));
    let mut lossless = b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f".to_vec();
    lossless.extend((99u32 | (49 << 14)).to_le_bytes()); // 100×50
    assert_eq!(image_size(&lossless), Some(("WebP", 100, 50)));
    assert_eq!(image_size(b"%PDF-1.7\n"), None);
    assert_eq!(image_size(&png(1, 1)[..20]), None); // truncated
}

#[test]
fn byte_sizes_read_as_finder_shows_them() {
    assert_eq!((human_bytes(512), human_bytes(48_000), human_bytes(6_100_000)), ("512 B".into(), "48 KB".into(), "6.1 MB".into()));
}

#[test]
fn the_listing_numbers_every_attachment_in_context() {
    let (_fx, dir) = world(&[("read-binary", &["big.png"]), ("run-shell", &[]), ("read-binary", &["small.jpg", "doc.pdf"])]);
    std::fs::write(dir.join("big.png"), png(4032, 3024)).unwrap();
    std::fs::write(dir.join("small.jpg"), jpeg(800, 600)).unwrap();
    std::fs::write(dir.join("doc.pdf"), b"%PDF-1.7\n").unwrap();
    let out = listing();
    assert!(out.contains("1. big.png  (read-binary at entry 1) PNG 4032×3024, 29 B --- over 2000 px"), "{out}");
    assert!(out.contains("2. small.jpg  (read-binary at entry 3) JPEG 800×600, 21 B\n"), "{out}");
    assert!(out.contains("3. doc.pdf  (read-binary at entry 3) PDF, 9 B"), "{out}");
}

#[test]
fn an_empty_conversation_says_so() {
    let (_fx, _dir) = world(&[]);
    assert!(listing().contains("no attachments in this agent's context"));
}

#[test]
fn a_missing_file_is_listed_as_not_sent() {
    let (_fx, _dir) = world(&[("read-binary", &["gone.png"])]);
    assert!(listing().contains("1. gone.png  (read-binary at entry 1) file gone --- missing: not sent"), "{}", listing());
}

#[test]
fn drop_moves_the_file_aside_and_restore_puts_it_back() {
    let (_fx, dir) = world(&[("read-binary", &["big.png"])]);
    std::fs::write(dir.join("big.png"), png(4032, 3024)).unwrap();
    let out = run("/attachments drop 1", &mut session()).1;
    assert!(out.contains("[dropped big.png (PNG 4032×3024, 29 B): no longer sent to the model"), "{out}");
    assert!(!dir.join("big.png").exists());
    assert!(dir.join(DROPPED_DIR).join("big.png").is_file());
    assert!(listing().contains("--- dropped: not sent"));
    assert!(run("/attachments drop 1", &mut session()).1.contains("already dropped"));
    assert!(run("/attachments shrink 1", &mut session()).1.contains("is dropped"));
    assert!(run("/attachments restore 1", &mut session()).1.contains("[restored big.png: sent to the model again]"));
    assert!(dir.join("big.png").is_file());
    assert!(run("/attachments restore 1", &mut session()).1.contains("neither dropped nor shrunk"));
}

#[test]
fn shrink_re_encodes_and_keeps_the_original() {
    let (fx, dir) = world(&[("read-binary", &["big.png"])]);
    std::fs::write(dir.join("big.png"), png(4032, 3024)).unwrap();
    fake_sips(&fx, FIT_TO_2000);
    let out = run("/attachments shrink 1", &mut session()).1;
    assert!(out.contains("[shrunk big.png: PNG 4032×3024, 29 B → PNG 2000×1500, 24 B; the original is kept"), "{out}");
    assert_eq!(size_of(&dir.join(ORIGINALS_DIR).join("big.png")), Some(("PNG", 4032, 3024)));
    assert!(listing().contains("--- shrunk: original kept"));
    assert!(run("/attachments shrink 1", &mut session()).1.contains("already shrunk"));
    assert!(run("/attachments restore 1", &mut session()).1.contains("the original is sent again"));
    assert_eq!(size_of(&dir.join("big.png")), Some(("PNG", 4032, 3024)));
}

#[test]
fn a_failed_shrink_leaves_the_original_in_place() {
    let (fx, dir) = world(&[("read-binary", &["big.png"])]);
    std::fs::write(dir.join("big.png"), png(4032, 3024)).unwrap();
    fake_sips(&fx, "echo garbage > $3; echo 'sips: no can do' >&2; exit 1");
    let out = run("/attachments shrink 1", &mut session()).1;
    assert!(out.contains("[ERROR: could not shrink big.png: sips: no can do]"), "{out}");
    assert_eq!(size_of(&dir.join("big.png")), Some(("PNG", 4032, 3024)));
    assert_eq!(state("big.png"), State::Sent);
}

#[test]
fn shrink_refuses_what_it_cannot_or_need_not_shrink() {
    let (_fx, dir) = world(&[("read-binary", &["small.png", "doc.pdf", "gone.png"])]);
    std::fs::write(dir.join("small.png"), png(2000, 100)).unwrap();
    std::fs::write(dir.join("doc.pdf"), b"%PDF-1.7\n").unwrap();
    assert!(run("/attachments shrink 1", &mut session()).1.contains("is 2000×100: it already fits 2000 px"));
    assert!(run("/attachments shrink 2", &mut session()).1.contains("not an image this can read"));
    assert!(run("/attachments shrink 3", &mut session()).1.contains("nothing to shrink"));
    assert!(run("/attachments drop 3", &mut session()).1.contains("nothing to drop"));
}

#[test]
fn a_stored_png_or_jpeg_over_2000_px_is_shrunk_and_restore_undoes_it() {
    let (fx, dir) = world(&[("read-binary", &["big.png", "photo.jpg", "fits.png", "anim.gif", "doc.pdf"])]);
    std::fs::write(dir.join("big.png"), png(4032, 3024)).unwrap();
    std::fs::write(dir.join("photo.jpg"), jpeg(3000, 4000)).unwrap();
    std::fs::write(dir.join("fits.png"), png(2000, 1000)).unwrap();
    let mut gif = b"GIF89a".to_vec();
    gif.extend([0xa0, 0x0f, 0xa0, 0x0f]); // 4000×4000: another format, left as it is
    std::fs::write(dir.join("anim.gif"), &gif).unwrap();
    std::fs::write(dir.join("doc.pdf"), b"%PDF-1.7\n").unwrap();
    fake_sips(&fx, FIT_TO_2000);
    assert_eq!(shrink_on_store("big.png"), Ok(true));
    assert_eq!(size_of(&dir.join("big.png")), Some(("PNG", 2000, 1500)));
    assert_eq!(size_of(&dir.join(ORIGINALS_DIR).join("big.png")), Some(("PNG", 4032, 3024)));
    assert_eq!(shrink_on_store("photo.jpg"), Ok(true));
    assert_eq!(state("photo.jpg"), State::Shrunk);
    for name in ["fits.png", "anim.gif", "doc.pdf", "gone.png"] {
        assert_eq!(shrink_on_store(name), Ok(false), "{name}");
        assert!(!dir.join(ORIGINALS_DIR).join(name).exists(), "{name}");
    }
    assert_eq!(size_of(&dir.join("anim.gif")), Some(("GIF", 4000, 4000)));
    // the listing shows it shrunk, and restore puts the original back
    assert!(listing().contains("1. big.png  (read-binary at entry 1) PNG 2000×1500, 24 B --- shrunk: original kept"), "{}", listing());
    assert!(run("/attachments restore 1", &mut session()).1.contains("the original is sent again"));
    assert_eq!(size_of(&dir.join("big.png")), Some(("PNG", 4032, 3024)));
}

#[test]
fn a_failed_shrink_on_store_keeps_the_original_and_says_why() {
    let (fx, dir) = world(&[("read-binary", &["big.png"])]);
    std::fs::write(dir.join("big.png"), png(4032, 3024)).unwrap();
    fake_sips(&fx, "echo garbage > $3; echo 'sips: no can do' >&2; exit 1");
    assert_eq!(shrink_on_store("big.png"), Err("could not shrink big.png: sips: no can do".into()));
    assert_eq!(size_of(&dir.join("big.png")), Some(("PNG", 4032, 3024)));
    assert_eq!(state("big.png"), State::Sent);
}

/// a copy into originals/ that fails partway leaves nothing there: a part copy would read as Shrunk, and restore would
/// put it over the good file (a folder in the file's place: it opens, then the first read fails)
#[test]
fn a_failed_copy_of_the_original_leaves_no_part_copy() {
    let (_fx, dir) = world(&[("read-binary", &["big.png"])]);
    std::fs::create_dir_all(dir.join("big.png")).unwrap();
    let kept = keep_and_resize("big.png", &dir.join("big.png"));
    assert!(kept.as_ref().is_err_and(|e| e.starts_with("cannot keep the original of big.png")), "{kept:?}");
    assert!(!dir.join(ORIGINALS_DIR).join("big.png").exists());
}

#[test]
fn a_bad_number_or_verb_is_refused() {
    let (_fx, dir) = world(&[("read-binary", &["a.png"])]);
    std::fs::write(dir.join("a.png"), png(10, 10)).unwrap();
    assert!(run("/attachments drop 2", &mut session()).1.contains("[ERROR: no attachment 2: /attachments lists 1 (numbered from 1)]"));
    assert!(run("/attachments drop 0", &mut session()).1.contains("no attachment 0"));
    assert!(run("/attachments zap 1", &mut session()).1.contains("usage: /attachments"));
    assert!(run("/attachments drop", &mut session()).1.contains("usage: /attachments"));
    assert!(run("/att", &mut session()).1.contains("1. a.png")); // the shortest unique prefix
}

#[test]
fn a_size_refusal_names_the_oversized_attachments() {
    let (_fx, dir) = world(&[("read-binary", &["small.png", "big.png"])]);
    std::fs::write(dir.join("small.png"), png(100, 100)).unwrap();
    std::fs::write(dir.join("big.png"), png(4032, 3024)).unwrap();
    let bedrock = "API error 400: messages.5.content.1.image.source.base64: image exceeds max allowed size: 8000 pixels";
    assert_eq!(refusal_hint(bedrock).as_deref(),
               Some("[the provider refused an image; likely: 2. big.png (PNG 4032×3024, 29 B) --- /attachments shrink <n> or \
                     drop <n> frees the agent's context]"));
    assert_eq!(refusal_hint("API error 429: rate limited"), None);
    assert_eq!(refusal_hint("API error 400: prompt is too long"), None);
    drop_one("big.png").unwrap();
    assert!(refusal_hint(bedrock).unwrap().starts_with("[the provider refused an image: /attachments lists"));
}

/// what a route too small for the request answers, in the shapes milo and the
/// providers report it
const UPLOAD_FAILURES: [&str; 6] = [
    "API error: io: Broken pipe (os error 32)",
    "request failed: Connection reset by peer (os error 54)",
    "API error 413: Payload Too Large",
    "HTTP status 413",
    "API error: request entity too large",
    "upstream said: payload too large",
];

#[test]
fn an_upload_failure_with_an_image_in_context_earns_the_hint() {
    let (_fx, dir) = world(&[("read-binary", &["doc.pdf", "photo.jpg"])]);
    std::fs::write(dir.join("doc.pdf"), b"%PDF-1.7\n").unwrap();
    std::fs::write(dir.join("photo.jpg"), jpeg(1600, 1200)).unwrap();
    for failure in UPLOAD_FAILURES {
        assert_eq!(refusal_hint(failure).as_deref(),
                   Some("[the request may be too large for the provider's route, and it carries images: 2. photo.jpg (JPEG \
                         1600×1200, 21 B) --- /attachments shrink <n> or drop <n> makes it smaller]"), "{failure}");
    }
    // unrelated errors still earn nothing, image or not
    for other in ["API error 500: overloaded", "API error 429: rate limited", "API error 400: prompt is too long",
                  "API error 401: invalid key 4130", "timed out after 600s"] {
        assert_eq!(refusal_hint(other), None, "{other}");
    }
}

#[test]
fn an_upload_failure_without_an_image_earns_nothing() {
    let (_fx, dir) = world(&[("read-binary", &["doc.pdf", "gone.png"])]);
    std::fs::write(dir.join("doc.pdf"), b"%PDF-1.7\n").unwrap();
    std::fs::write(dir.join("gone.png"), png(100, 100)).unwrap();
    drop_one("gone.png").unwrap(); // dropped: no longer sent
    for failure in UPLOAD_FAILURES {
        assert_eq!(refusal_hint(failure), None, "{failure}");
    }
}
