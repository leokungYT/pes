use crate::files::{
    apply_coin_tag, carry_coin_tag, export_base_name, export_final_name, save_result,
    BACKUP_ID_DIR, CHECK_COIN_DIR, FAST_RANDOM_DIR, FILE_ERROR_DIR, FOUND_HERO_DIR, NO_HERO_DIR,
    RANDOM_FAIL_DIR,
};
use crate::ocr::{
    extar_img_confirm, is_hero_match, parse_hero_config, read_screen_text, scan_find_img,
};
use crate::vision::Region;
use crate::worker::{FlowAbort, FlowResult, WorkerCtx};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ═════════════════════════════════════════════════════════════════════════════
// 1. GETCODE
// ═════════════════════════════════════════════════════════════════════════════
pub fn run_getcode(ctx: &mut WorkerCtx) -> FlowResult<()> {
    ctx.log("GetCode sequence started...", Some("GetCode"), Some("working"));
    let nav = [
        ("getcode1.bmp", "getcode2.bmp"),
        ("getcode2.bmp", "getcode3.bmp"),
        ("getcode3.bmp", "getcode4.bmp"),
        ("getcode4.bmp", "getcode5.bmp"),
    ];
    for (curr, next) in nav {
        ctx.log(&format!("Waiting {}...", curr), Some(curr), None);
        let mut last_click = Instant::now() - Duration::from_secs(5);
        loop {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if ctx.find_img(&img, next, 0.9).is_some() {
                    break;
                }
                if let Some((x, y)) = ctx.find_img(&img, curr, 0.9) {
                    if last_click.elapsed() >= Duration::from_millis(600) {
                        ctx.adb.click(&ctx.serial, x, y);
                        last_click = Instant::now();
                    }
                }
            }
            ctx.sleep_checked(Duration::from_millis(300))?;
        }
    }

    let code_text = ctx.cfg.getcode_text.clone();
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_uppercase())
            .collect()
    };

    let mut code_done = false;
    let mut new_getcode_recovered = false;

    for round in 0..3 {
        if round > 0 {
            ctx.log(
                &format!("Restarting getcode4 (round {}/3)...", round + 1),
                Some("getcode4"),
                None,
            );
            let mut last_c = Instant::now() - Duration::from_secs(5);
            loop {
                ctx.check_abort()?;
                if let Some(img) = ctx.get_screen_capture()? {
                    if ctx.find_img(&img, "getcode5.bmp", 0.9).is_some() {
                        break;
                    }
                    if let Some((x, y)) = ctx.find_img(&img, "getcode4.bmp", 0.9) {
                        if last_c.elapsed() >= Duration::from_millis(600) {
                            ctx.adb.click(&ctx.serial, x, y);
                            last_c = Instant::now();
                        }
                    }
                }
                ctx.sleep_checked(Duration::from_millis(300))?;
            }
        }

        // Wait for getcode5
        let (gc5_x, gc5_y, code_box) = loop {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if let Some((x, y)) = ctx.find_img(&img, "getcode5.bmp", 0.9) {
                    let r = ctx.templates.get("getcode5.bmp").map(|t| {
                        let bx = (x as isize - (t.w as isize / 2) - 15).max(0) as usize;
                        let by = (y as isize - (t.h as isize / 2) - 10).max(0) as usize;
                        let bw = (t.w + 340).min(img.width.saturating_sub(bx));
                        let bh = (t.h + 20).min(img.height.saturating_sub(by));
                        Region { x: bx, y: by, w: bw, h: bh }
                    });
                    break (x, y, r);
                }
            }
            ctx.sleep_checked(Duration::from_millis(500))?;
        };

        for _ in 0..3 {
            ctx.check_abort()?;
            ctx.adb.click(&ctx.serial, gc5_x, gc5_y);
            ctx.sleep_checked(Duration::from_millis(800))?;
        }

        for try_i in 0..3 {
            let _ = ctx.adb.shell(&ctx.serial, "input keyevent 123");
            let bs = vec!["input keyevent 67"; 30].join(" ; ");
            let _ = ctx.adb.shell(&ctx.serial, &bs);
            ctx.sleep_checked(Duration::from_millis(500))?;
            ctx.adb.click(&ctx.serial, gc5_x, gc5_y);
            ctx.sleep_checked(Duration::from_millis(400))?;

            if try_i < 2 {
                ctx.adb.input_text(&ctx.serial, &code_text);
                ctx.sleep_checked(Duration::from_millis(1500))?;
            } else {
                for ch in code_text.chars() {
                    ctx.adb.input_text(&ctx.serial, &ch.to_string());
                    ctx.sleep_checked(Duration::from_millis(150))?;
                }
                ctx.sleep_checked(Duration::from_secs(1))?;
            }

            if let Some(r) = code_box {
                if let Some(im_r) = ctx.get_screen_capture()? {
                    let got = read_screen_text(&im_r, Some(r), &ctx.serial, ctx.cfg.debug_ocr);
                    if norm(&got) == norm(&code_text) {
                        ctx.log(&format!("Code verified: {}", got), Some("Type Code OK"), None);
                        break;
                    }
                }
            } else {
                break;
            }
        }

        ctx.sleep_checked(Duration::from_secs(5))?;

        // Click getcode6 up to 10 times
        let mut gc6_clicks = 0usize;
        let mut last_c6 = Instant::now() - Duration::from_secs(5);
        let mut gc6_ok = false;
        let mut gc6_over = false;

        loop {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if ctx.find_img(&img, "okcode.bmp", 0.9).is_some()
                    || ctx.find_img(&img, "codesom.bmp", 0.9).is_some()
                {
                    gc6_ok = true;
                    break;
                }
                if let Some((x6, y6)) = ctx.find_img(&img, "getcode6.bmp", 0.9) {
                    if gc6_clicks >= 10 {
                        gc6_over = true;
                        break;
                    }
                    if last_c6.elapsed() >= Duration::from_millis(800) {
                        ctx.adb.click(&ctx.serial, x6, y6);
                        last_c6 = Instant::now();
                        gc6_clicks += 1;
                    }
                } else if gc6_clicks > 0 {
                    gc6_ok = true;
                    ctx.sleep_checked(Duration::from_secs(1))?;
                    break;
                }
            }
            ctx.sleep_checked(Duration::from_millis(300))?;
        }

        if gc6_ok {
            code_done = true;
            break;
        }
        if gc6_over {
            for _ in 0..6 {
                ctx.check_abort()?;
                if let Some(img_c) = ctx.get_screen_capture()? {
                    if let Some((xc, yc)) = ctx.find_img(&img_c, "cancel.bmp", 0.9) {
                        ctx.adb.click(&ctx.serial, xc, yc);
                        ctx.sleep_checked(Duration::from_millis(1200))?;
                        continue;
                    }
                }
                break;
            }
        }
    }

    // Watch for new-getcode.bmp (10s)
    let dl_ng = Instant::now() + Duration::from_secs(10);
    while Instant::now() < dl_ng {
        ctx.check_abort()?;
        if let Some(img) = ctx.get_screen_capture()? {
            if ctx.find_img(&img, "new-getcode.bmp", 0.9).is_some() {
                loop {
                    ctx.check_abort()?;
                    if let Some(im2) = ctx.get_screen_capture()? {
                        if let Some((x, y)) = ctx.find_img(&im2, "new-getcode.bmp", 0.9) {
                            ctx.adb.click(&ctx.serial, x, y);
                            ctx.sleep_checked(Duration::from_millis(500))?;
                            continue;
                        }
                    }
                    break;
                }
                loop {
                    ctx.check_abort()?;
                    if let Some(im_c) = ctx.fast_screencap() {
                        if let Some((xc, yc)) = ctx.find_img(&im_c, "cancel.bmp", 0.9) {
                            ctx.click_cancel_until_gone(xc, yc, "GetCode Cancel")?;
                            new_getcode_recovered = true;
                            break;
                        }
                    }
                    ctx.sleep_checked(Duration::from_millis(300))?;
                }
                break;
            }
        }
        ctx.sleep_checked(Duration::from_millis(300))?;
    }

    let _ = code_done;

    if !new_getcode_recovered {
        let dl_res = Instant::now() + Duration::from_secs(45);
        while Instant::now() < dl_res {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if let Some((x, y)) = ctx.find_img(&img, "okcode.bmp", 0.9) {
                    ctx.adb.click(&ctx.serial, x, y);
                    ctx.sleep_checked(Duration::from_secs(1))?;
                    break;
                }
                if ctx.find_img(&img, "codesom.bmp", 0.9).is_some() {
                    break;
                }
            }
            ctx.sleep_checked(Duration::from_millis(500))?;
        }
    }

    // Back spam until cancel (2 rounds)
    for round in 1..=2 {
        ctx.log(&format!("GetCode Back spam round {}/2", round), Some("GetCode Back"), None);
        loop {
            ctx.check_abort()?;
            ctx.adb.keyevent(&ctx.serial, "4");
            ctx.sleep_checked(Duration::from_millis(400))?;
            if let Some(img) = ctx.get_screen_capture()? {
                if let Some((xc, yc)) = ctx.find_img(&img, "cancel.bmp", 0.8) {
                    ctx.click_cancel_until_gone(xc, yc, "GetCode Cancel")?;
                    break;
                }
            }
        }
    }

    // Click fixcode up to 5 times
    let mut fc_clicked = 0usize;
    let dl_fc = Instant::now() + Duration::from_secs(30);
    while Instant::now() < dl_fc {
        ctx.check_abort()?;
        if let Some(img) = ctx.get_screen_capture()? {
            if let Some((x, y)) = ctx.find_img(&img, "fixcode.bmp", 0.9) {
                ctx.adb.click(&ctx.serial, x, y);
                fc_clicked += 1;
                if fc_clicked >= 5 {
                    ctx.sleep_checked(Duration::from_secs(1))?;
                    break;
                }
                ctx.sleep_checked(Duration::from_millis(600))?;
                continue;
            } else if fc_clicked > 0 {
                ctx.sleep_checked(Duration::from_secs(1))?;
                break;
            }
        }
        ctx.sleep_checked(Duration::from_millis(500))?;
    }

    ctx.log("GetCode completed!", Some("GetCode Done"), None);
    Ok(())
}

// ═════════════════════════════════════════════════════════════════════════════
// 2. GETQUEST
// ═════════════════════════════════════════════════════════════════════════════
fn gq_click_until_gone(ctx: &mut WorkerCtx, path: &str, timeout_secs: Option<u64>) -> FlowResult<Option<(i32, i32)>> {
    let dl = timeout_secs.map(|s| Instant::now() + Duration::from_secs(s));
    while dl.map(|d| Instant::now() < d).unwrap_or(true) {
        ctx.check_abort()?;
        if let Some(img) = ctx.get_screen_capture()? {
            if let Some((x, y)) = ctx.find_img(&img, path, 0.8) {
                ctx.adb.click(&ctx.serial, x, y);
                ctx.sleep_checked(Duration::from_millis(1500))?;
                let retry_end = Instant::now() + Duration::from_secs(8);
                while Instant::now() < retry_end {
                    ctx.check_abort()?;
                    if let Some(im2) = ctx.get_screen_capture()? {
                        if ctx.find_img(&im2, path, 0.8).is_none() {
                            break;
                        }
                    }
                    ctx.adb.click(&ctx.serial, x, y);
                    ctx.sleep_checked(Duration::from_secs(1))?;
                }
                return Ok(Some((x, y)));
            }
        }
        ctx.sleep_checked(Duration::from_millis(800))?;
    }
    Ok(None)
}

fn back_until_cancel(ctx: &mut WorkerCtx, tag: &str) -> FlowResult<()> {
    loop {
        ctx.check_abort()?;
        ctx.adb.keyevent(&ctx.serial, "4");
        ctx.sleep_checked(Duration::from_millis(400))?;
        if let Some(img) = ctx.get_screen_capture()? {
            if let Some((xc, yc)) = ctx.find_img(&img, "cancel.bmp", 0.8) {
                ctx.click_cancel_until_gone(xc, yc, tag)?;
                return Ok(());
            }
        }
    }
}

pub fn run_getquest(ctx: &mut WorkerCtx) -> FlowResult<()> {
    ctx.log("GetQuest sequence started...", Some("GetQuest"), Some("working"));
    back_until_cancel(ctx, "GQ Init Cancel")?;

    let gq_dir = ctx.cfg.getquest_img_dir.clone();
    ctx.gq_active = true;
    let res = (|| -> FlowResult<()> {
        let mut start_from_gq8 = false;
        loop {
            let inner = (|| -> FlowResult<()> {
                if !start_from_gq8 {
                    let mut last_xy = (480, 270);
                    for i in 1..=5 {
                        let p = format!("{}/getquest{}.bmp", gq_dir, i);
                        let t = if i == 5 { Some(10) } else { None };
                        if let Some(xy) = gq_click_until_gone(ctx, &p, t)? {
                            last_xy = xy;
                        }
                    }

                    // Spam click last_xy until getquest6 (10s)
                    let p6 = format!("{}/getquest6.bmp", gq_dir);
                    let dl6 = Instant::now() + Duration::from_secs(10);
                    while Instant::now() < dl6 {
                        ctx.check_abort()?;
                        if let Some(img) = ctx.get_screen_capture()? {
                            if ctx.find_img(&img, &p6, 0.8).is_some() {
                                break;
                            }
                        }
                        ctx.adb.click(&ctx.serial, last_xy.0, last_xy.1);
                        ctx.sleep_checked(Duration::from_millis(500))?;
                    }

                    // Click getquest6 until gone (8s)
                    let mut last_seen = Instant::now();
                    while last_seen.elapsed() < Duration::from_secs(8) {
                        ctx.check_abort()?;
                        if let Some(img) = ctx.get_screen_capture()? {
                            if let Some((x6, y6)) = ctx.find_img(&img, &p6, 0.8) {
                                ctx.adb.click(&ctx.serial, x6, y6);
                                last_seen = Instant::now();
                                ctx.sleep_checked(Duration::from_millis(500))?;
                                continue;
                            }
                        }
                        ctx.sleep_checked(Duration::from_millis(500))?;
                    }

                    let p7 = format!("{}/getquest7.bmp", gq_dir);
                    let _ = gq_click_until_gone(ctx, &p7, Some(10))?;
                    back_until_cancel(ctx, "gq7 Cancel")?;
                }

                // Phase 5: getquest8..11
                for i in 8..=11 {
                    if i == 10 {
                        let pfix10 = format!("{}/getquestfix10.png", gq_dir);
                        let p11 = format!("{}/getquest11.bmp", gq_dir);
                        loop {
                            ctx.check_abort()?;
                            if let Some(img) = ctx.get_screen_capture()? {
                                if ctx.find_img(&img, &pfix10, 0.8).is_some() {
                                    loop {
                                        ctx.check_abort()?;
                                        ctx.adb.click(&ctx.serial, 86, 413);
                                        ctx.sleep_checked(Duration::from_secs(1))?;
                                        if let Some(im2) = ctx.get_screen_capture()? {
                                            if ctx.find_img(&im2, &p11, 0.8).is_some() {
                                                break;
                                            }
                                        }
                                    }
                                    break;
                                }
                            }
                            ctx.sleep_checked(Duration::from_millis(800))?;
                        }
                        continue;
                    }
                    let p = format!("{}/getquest{}.bmp", gq_dir, i);
                    let _ = gq_click_until_gone(ctx, &p, Some(15))?;
                }

                ctx.adb.draganddrop(&ctx.serial, 96, 124, 691, 205, 5000);
                ctx.sleep_checked(Duration::from_millis(1500))?;
                back_until_cancel(ctx, "gq11 Cancel")?;

                // Phase 6: getquest12..14 -> waitquest -> getquest15
                for i in 12..=14 {
                    let p = format!("{}/getquest{}.bmp", gq_dir, i);
                    let _ = gq_click_until_gone(ctx, &p, None)?;
                }
                let pwq = format!("{}/waitquest.bmp", gq_dir);
                loop {
                    ctx.check_abort()?;
                    if let Some(img) = ctx.get_screen_capture()? {
                        if ctx.find_img(&img, &pwq, 0.8).is_some() {
                            ctx.sleep_checked(Duration::from_secs(1))?;
                            break;
                        }
                    }
                    ctx.sleep_checked(Duration::from_secs(1))?;
                }
                let p15 = format!("{}/getquest15.bmp", gq_dir);
                let _ = gq_click_until_gone(ctx, &p15, None)?;

                // Phase 7: QuestFive sequence
                loop {
                    ctx.check_abort()?;
                    ctx.sleep_checked(Duration::from_secs(10))?;
                    ctx.adb.draganddrop(&ctx.serial, 96, 124, 691, 205, 5000);
                    ctx.sleep_checked(Duration::from_millis(200))?;

                    let pq1 = format!("{}/questfive1.bmp", gq_dir);
                    if gq_click_until_gone(ctx, &pq1, Some(10))?.is_none() {
                        continue;
                    }
                    ctx.sleep_checked(Duration::from_secs(2))?;
                    let cp1 = format!("{}/checkpointquest1.bmp", gq_dir);
                    let has_cp1 = ctx
                        .get_screen_capture()?
                        .map(|im| ctx.find_img(&im, &cp1, 0.8).is_some())
                        .unwrap_or(false);
                    if !has_cp1 {
                        continue;
                    }

                    let pq2 = format!("{}/questfive2.bmp", gq_dir);
                    let pq3 = format!("{}/questfive3.bmp", gq_dir);
                    let _ = gq_click_until_gone(ctx, &pq2, None)?;
                    let _ = gq_click_until_gone(ctx, &pq3, None)?;

                    // Loop questfive4 -> questfive5 until checkpointquest2
                    let cp2 = format!("{}/checkpointquest2.bmp", gq_dir);
                    let pq4 = format!("{}/questfive4.bmp", gq_dir);
                    let pq5 = format!("{}/questfive5.bmp", gq_dir);
                    loop {
                        ctx.check_abort()?;
                        if let Some(im) = ctx.get_screen_capture()? {
                            if ctx.find_img(&im, &cp2, 0.8).is_some() {
                                break;
                            }
                            if let Some((x, y)) = ctx.find_img(&im, &pq4, 0.8) {
                                ctx.adb.click(&ctx.serial, x, y);
                                ctx.sleep_checked(Duration::from_millis(1500))?;
                            } else if let Some((x, y)) = ctx.find_img(&im, &pq5, 0.8) {
                                ctx.adb.click(&ctx.serial, x, y);
                                ctx.sleep_checked(Duration::from_millis(1500))?;
                            }
                        }
                        ctx.sleep_checked(Duration::from_millis(600))?;
                    }

                    for i in 6..=9 {
                        let p = format!("{}/questfive{}.bmp", gq_dir, i);
                        let _ = gq_click_until_gone(ctx, &p, None)?;
                    }

                    // Long-press questfive10 until chekcpointquest3
                    let cp3 = format!("{}/chekcpointquest3.bmp", gq_dir);
                    let pq10 = format!("{}/questfive10.bmp", gq_dir);
                    loop {
                        ctx.check_abort()?;
                        if let Some(im) = ctx.get_screen_capture()? {
                            if ctx.find_img(&im, &cp3, 0.8).is_some() {
                                break;
                            }
                            if let Some((x, y)) = ctx.find_img(&im, &pq10, 0.8) {
                                ctx.adb.swipe(&ctx.serial, x, y, x, y, 5000);
                                ctx.sleep_checked(Duration::from_millis(5500))?;
                            }
                        }
                        ctx.sleep_checked(Duration::from_millis(200))?;
                    }

                    for i in 11..=12 {
                        let p = format!("{}/questfive{}.bmp", gq_dir, i);
                        let _ = gq_click_until_gone(ctx, &p, None)?;
                    }

                    // Long-press questfive13 until checkpointquest4
                    let cp4 = format!("{}/checkpointquest4.bmp", gq_dir);
                    let pq13 = format!("{}/questfive13.bmp", gq_dir);
                    loop {
                        ctx.check_abort()?;
                        if let Some(im) = ctx.get_screen_capture()? {
                            if ctx.find_img(&im, &cp4, 0.8).is_some() {
                                break;
                            }
                            if let Some((x, y)) = ctx.find_img(&im, &pq13, 0.8) {
                                ctx.adb.swipe(&ctx.serial, x, y, x, y, 7000);
                                ctx.sleep_checked(Duration::from_millis(7500))?;
                            }
                        }
                        ctx.sleep_checked(Duration::from_millis(200))?;
                    }

                    let pq14 = format!("{}/questfive14.bmp", gq_dir);
                    let _ = gq_click_until_gone(ctx, &pq14, None)?;
                    back_until_cancel(ctx, "QuestFive Cancel")?;
                    break;
                }
                Ok(())
            })();

            match inner {
                Ok(()) => break,
                Err(FlowAbort::RestartFromQuest8) => {
                    start_from_gq8 = true;
                    ctx.sleep_checked(Duration::from_secs(1))?;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    })();

    ctx.gq_active = false;
    res
}

// ═════════════════════════════════════════════════════════════════════════════
// 3. BOX
// ═════════════════════════════════════════════════════════════════════════════
pub fn run_box(ctx: &mut WorkerCtx) -> FlowResult<()> {
    ctx.log("Box sequence started...", Some("Box Mode"), Some("working"));
    let mut box2_found = false;
    let mut box1_retry = 0usize;

    while !box2_found {
        ctx.check_abort()?;
        // box1
        let start = Instant::now();
        let mut box1_found = false;
        while start.elapsed() < Duration::from_secs(15) {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if let Some((x, y)) = ctx.find_img(&img, "box1.bmp", 0.8) {
                    ctx.adb.click(&ctx.serial, x, y);
                    ctx.sleep_checked(Duration::from_secs(4))?;
                    let _ = ctx.find_and_click_optional("ad-rewardfix1.bmp", 5.0, "box1 AdFix")?;
                    box1_found = true;
                    break;
                }
            }
            ctx.sleep_checked(Duration::from_millis(1200))?;
        }

        if !box1_found {
            box1_retry += 1;
            if box1_retry >= 3 {
                ctx.trigger_restart_from_play8("box1 not found 3x")?;
            }
            continue;
        }

        // box2
        let start2 = Instant::now();
        while start2.elapsed() < Duration::from_secs(25) {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if let Some((x, y)) = ctx.find_img(&img, "box2.bmp", 0.8) {
                    let r_start = Instant::now();
                    loop {
                        ctx.check_abort()?;
                        ctx.adb.click(&ctx.serial, x, y);
                        ctx.sleep_checked(Duration::from_millis(1500))?;
                        if let Some(im_c) = ctx.get_screen_capture()? {
                            if ctx.find_img(&im_c, "box2.bmp", 0.8).is_none() || r_start.elapsed() > Duration::from_secs(5) {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    ctx.sleep_checked(Duration::from_millis(2500))?;
                    box2_found = true;
                    break;
                }
            }
            ctx.sleep_checked(Duration::from_millis(1200))?;
        }
    }

    // box3 (click until absent for 5s)
    let mut last_seen = Instant::now();
    while last_seen.elapsed() < Duration::from_secs(5) {
        ctx.check_abort()?;
        if let Some(img) = ctx.get_screen_capture()? {
            if let Some((x, y)) = ctx.find_img(&img, "box3.bmp", 0.8) {
                ctx.adb.click(&ctx.serial, x, y);
                ctx.sleep_checked(Duration::from_secs(4))?;
                last_seen = Instant::now();
                continue;
            }
        }
        ctx.sleep_checked(Duration::from_secs(1))?;
    }

    // box4
    loop {
        ctx.check_abort()?;
        if let Some(img) = ctx.get_screen_capture()? {
            if let Some((x, y)) = ctx.find_img(&img, "box4.bmp", 0.8) {
                let _ = ctx.click_img_until_gone(
                    "box4.bmp", x, y, 3.0, Some(90.0), 0.8, "box4", 1.5, 0.0, &[],
                )?;
                ctx.sleep_checked(Duration::from_secs(4))?;
                break;
            }
        }
        ctx.sleep_checked(Duration::from_secs(1))?;
    }
    Ok(())
}

// ═════════════════════════════════════════════════════════════════════════════
// 4. GACHA MAIN (DO_GACHA / NEW_GACHA / CUSTOM_GACHA / GACHA500)
// ═════════════════════════════════════════════════════════════════════════════
fn g500_checkpoint_then_next(ctx: &mut WorkerCtx, tag: &str) -> FlowResult<bool> {
    let dl_cp = Instant::now() + Duration::from_secs(30);
    let mut found_cp = false;
    while Instant::now() < dl_cp {
        ctx.check_abort()?;
        if let Some(img) = ctx.get_screen_capture()? {
            if ctx.find_img(&img, "checkpointgacha.bmp", 0.8).is_some() {
                found_cp = true;
                break;
            }
        }
        ctx.sleep_checked(Duration::from_millis(300))?;
    }
    if !found_cp {
        return Ok(false);
    }

    let dl_n = Instant::now() + Duration::from_secs(20);
    while Instant::now() < dl_n {
        ctx.check_abort()?;
        if let Some(img) = ctx.get_screen_capture()? {
            if let Some((x, y)) = ctx.find_img(&img, "next.bmp", 0.8) {
                ctx.click_next_until_gone(x, y, tag)?;
                return Ok(true);
            }
        }
        ctx.sleep_checked(Duration::from_millis(300))?;
    }
    Ok(false)
}

fn g500_check_coin_and_collect(
    ctx: &mut WorkerCtx,
    file_path: &Path,
    original_name: &str,
    img: &crate::vision::ScreenFrame,
    collect: bool,
) -> FlowResult<()> {
    let coin_val = ctx.read_coin_now(img);
    ctx.log(
        &format!(
            "G500 Coin = {} (threshold {})",
            coin_val, ctx.cfg.coin_gacha_threshold
        ),
        Some("G500-Coin"),
        None,
    );
    if !collect || coin_val < ctx.cfg.coin_gacha_threshold {
        return Ok(());
    }
    let coin_s = coin_val.to_string();
    let final_name = apply_coin_tag(&export_base_name(file_path, original_name), Some(&coin_s));
    let coin_dir = format!("coin{}+", ctx.cfg.coin_gacha_threshold);
    ctx.adb.force_stop(&ctx.serial);
    ctx.sleep_checked(Duration::from_secs(1))?;
    if file_path.is_file() {
        let dest = Path::new(&coin_dir).join(&final_name);
        let _ = save_result(file_path, &dest);
    }
    ctx.state.file_queue.release(original_name);
    Err(FlowAbort::GachaCoinCollected(format!(
        "coin {} >= {}",
        coin_val, ctx.cfg.coin_gacha_threshold
    )))
}

pub fn run_gacha_main(
    ctx: &mut WorkerCtx,
    file_path: &Path,
    original_name: &str,
) -> FlowResult<Option<String>> {
    ctx.log("Gacha sequence started...", Some("Gacha Mode"), Some("working"));
    ctx.disable_fixout = true;
    ctx.in_gacha = true;
    ctx.gacha_backhome_seen = None;
    ctx.unlock_hero_seen = None;

    let mut gacha_hero_found: Option<String> = None;

    let res = (|| -> FlowResult<()> {
        loop {
            let attempt = (|| -> FlowResult<()> {
                if ctx.cfg.new_gacha {
                    ctx.in_new_gacha_loop = true;
                    let ng_res = (|| -> FlowResult<()> {
                        // Step 1: wait/click ch/new-gacha1.bmp
                        let mut fixswap_first: Option<Instant> = None;
                        let mut fixswap_triggered = false;
                        loop {
                            ctx.check_abort()?;
                            let Some(img) = ctx.get_screen_capture()? else {
                                ctx.sleep_checked(Duration::from_millis(150))?;
                                continue;
                            };
                            let (Some(img), _) = ctx.check_and_click_fixback(img, true)? else {
                                continue;
                            };

                            if let Some((xf, yf)) = ctx.find_img(&img, "fixswap.bmp", 0.8) {
                                if fixswap_triggered
                                    || fixswap_first.map(|t| t.elapsed() >= Duration::from_secs(10)).unwrap_or(false)
                                {
                                    ctx.adb.click(&ctx.serial, xf, yf);
                                    fixswap_triggered = true;
                                    ctx.sleep_checked(Duration::from_millis(1500))?;
                                    continue;
                                } else if fixswap_first.is_none() {
                                    fixswap_first = Some(Instant::now());
                                }
                            } else {
                                fixswap_first = None;
                                fixswap_triggered = false;
                            }

                            if let Some((x, y)) = ctx.find_img(&img, "ch/new-gacha1.bmp", 0.95) {
                                if ctx.cfg.gacha500 {
                                    g500_check_coin_and_collect(
                                        ctx,
                                        file_path,
                                        original_name,
                                        &img,
                                        !ctx.cfg.only_gacha500,
                                    )?;
                                }
                                ctx.adb.click(&ctx.serial, x, y);
                                ctx.sleep_checked(Duration::from_millis(1500))?;
                                break;
                            }

                            if ctx.cfg.new_gacha_swipe {
                                ctx.adb.swipe(&ctx.serial, 200, 243, 500, 240, 10000);
                                ctx.sleep_checked(Duration::from_millis(2500))?;
                            } else {
                                ctx.sleep_checked(Duration::from_millis(200))?;
                            }
                        }

                        // Step 2: wait new-gacha1 + checkpoint-gacha4
                        loop {
                            ctx.check_abort()?;
                            let Some(img) = ctx.get_screen_capture()? else {
                                ctx.sleep_checked(Duration::from_millis(150))?;
                                continue;
                            };
                            let (Some(img), _) = ctx.check_and_click_fixback(img, true)? else {
                                continue;
                            };

                            let cp4 = ctx.find_img(&img, "ch/checkpoint-gacha4.png", ctx.cfg.cp_gacha4_threshold);
                            let ng1 = ctx.find_img(&img, "ch/new-gacha1.bmp", 0.95);
                            if cp4.is_some() {
                                if let Some((x, y)) = ng1 {
                                    ctx.adb.click(&ctx.serial, x, y);
                                    ctx.sleep_checked(Duration::from_millis(1500))?;
                                }
                                break;
                            }
                            if let Some((x, y)) = ng1 {
                                ctx.adb.click(&ctx.serial, x, y);
                                ctx.sleep_checked(Duration::from_secs(1))?;
                            } else if ctx.cfg.new_gacha_swipe {
                                ctx.adb.swipe(&ctx.serial, 200, 243, 500, 240, 10000);
                                ctx.sleep_checked(Duration::from_millis(2500))?;
                            } else {
                                ctx.sleep_checked(Duration::from_millis(1500))?;
                            }
                        }
                        Ok(())
                    })();
                    ctx.in_new_gacha_loop = false;
                    ng_res?;
                } else {
                    // Classic gacha1 -> gacha2 -> swipe gacha3
                    let mut goto_g4 = false;
                    for i in 1..=2 {
                        if goto_g4 {
                            break;
                        }
                        let name = format!("gacha{}.bmp", i);
                        loop {
                            ctx.check_abort()?;
                            if let Some(img) = ctx.get_screen_capture()? {
                                let (Some(img), fg4) = ctx.check_and_click_fixback(img, true)? else {
                                    continue;
                                };
                                if fg4 {
                                    goto_g4 = true;
                                    break;
                                }
                                if let Some((x, y)) = ctx.find_img(&img, &name, 0.8) {
                                    if i == 2 {
                                        let _ = ctx.click_img_until_gone(
                                            &name, x, y, 3.0, Some(60.0), 0.8, "gacha2", 1.5, 0.0, &[],
                                        )?;
                                        let _ = ctx.find_and_click_optional("ad-rewardfix1.bmp", 5.0, "ad-reward")?;
                                    } else {
                                        ctx.adb.click(&ctx.serial, x, y);
                                    }
                                    ctx.sleep_checked(Duration::from_secs(4))?;
                                    break;
                                }
                            }
                            ctx.sleep_checked(Duration::from_secs(1))?;
                        }
                    }

                    if !goto_g4 {
                        let mut found_g3 = false;
                        loop {
                            ctx.check_abort()?;
                            if let Some(img) = ctx.get_screen_capture()? {
                                let (Some(img), fg4) = ctx.check_and_click_fixback(img, true)? else {
                                    continue;
                                };
                                if fg4 {
                                    break;
                                }
                                if let Some((x, y)) = ctx.find_img(&img, "gacha3.bmp", 0.8) {
                                    ctx.adb.click(&ctx.serial, x, y);
                                    ctx.sleep_checked(Duration::from_secs(2))?;
                                    found_g3 = true;
                                    continue;
                                } else if found_g3 {
                                    break;
                                }
                            }
                            ctx.adb.swipe(&ctx.serial, 618, 308, 54, 306, 5000);
                            ctx.sleep_checked(Duration::from_secs(2))?;
                        }
                    }
                }

                // Custom Gacha / GACHA500 vs Normal Gacha
                if ctx.cfg.custom_gacha || ctx.cfg.gacha500 {
                    let mut rounds = 0usize;
                    let mut g500_done = false;
                    loop {
                        if ctx.cfg.gacha_loop_limit > 0 && rounds >= ctx.cfg.gacha_loop_limit {
                            break;
                        }
                        rounds += 1;

                        // GACHA500 step2
                        if ctx.cfg.gacha500 && (ctx.cfg.one_gacha500 || ctx.cfg.only_gacha500 || !g500_done) {
                            g500_done = true;
                            let mut g500_out900 = false;
                            let mut g500_worked = false;

                            if !ctx.cfg.only_gacha500 {
                                // gacha4v2 (8s) -> gacha5v2
                                let dl = Instant::now() + Duration::from_secs(8);
                                let mut pts_g4v2 = None;
                                while Instant::now() < dl {
                                    ctx.check_abort()?;
                                    if let Some(img) = ctx.get_screen_capture()? {
                                        let (Some(img), _) = ctx.check_and_click_fixback(img, false)? else {
                                            continue;
                                        };
                                        if let Some(p) = ctx.find_img(&img, "gacha4v2.bmp", 0.8) {
                                            pts_g4v2 = Some(p);
                                            break;
                                        }
                                        if ctx.find_img(&img, "ch/out900.bmp", 0.95).is_some() {
                                            g500_out900 = true;
                                            break;
                                        }
                                    }
                                    ctx.sleep_checked(Duration::from_millis(200))?;
                                }

                                if let Some((x4, y4)) = pts_g4v2 {
                                    let _ = ctx.click_img_until_gone(
                                        "gacha4v2.bmp", x4, y4, 3.0, None, 0.8, "G4v2", 1.5, 0.0, &[],
                                    )?;
                                    let w_start = Instant::now();
                                    let mut clicked_g5v2 = false;
                                    while w_start.elapsed() < Duration::from_secs(70) {
                                        ctx.check_abort()?;
                                        if let Some(img) = ctx.get_screen_capture()? {
                                            let (Some(img), _) = ctx.check_and_click_fixback(img, false)? else {
                                                continue;
                                            };
                                            if let Some((x5, y5)) = ctx.find_img(&img, "gacha5v2.bmp", 0.8) {
                                                let _ = ctx.click_img_until_gone(
                                                    "gacha5v2.bmp", x5, y5, 3.0, None, 0.8, "G5v2", 1.5, 0.0, &[],
                                                )?;
                                                clicked_g5v2 = true;
                                                break;
                                            }
                                            if ctx.find_img(&img, "ch/out900.bmp", 0.95).is_some() {
                                                g500_out900 = true;
                                                break;
                                            }
                                            if let Some((nx, ny)) = ctx.find_img(&img, "next.bmp", 0.8) {
                                                ctx.click_next_until_gone(nx, ny, "G5v2 Next")?;
                                                continue;
                                            }
                                        }
                                        ctx.sleep_checked(Duration::from_millis(200))?;
                                    }
                                    if clicked_g5v2 {
                                        let _ = g500_checkpoint_then_next(ctx, "G4v2")?;
                                    }
                                }
                            }

                            // gacha500
                            let mut pts_g500 = None;
                            while !g500_out900 {
                                ctx.check_abort()?;
                                if let Some(img) = ctx.get_screen_capture()? {
                                    if let Some(p) = ctx.find_img(&img, "ch/gacha500.png", 0.95) {
                                        pts_g500 = Some(p);
                                        break;
                                    }
                                    if ctx.find_img(&img, "ch/out900.bmp", 0.95).is_some() {
                                        g500_out900 = true;
                                        break;
                                    }
                                    if let Some((nx, ny)) = ctx.find_img(&img, "next.bmp", 0.8) {
                                        ctx.click_next_until_gone(nx, ny, "G500 Next")?;
                                        continue;
                                    }
                                }
                                ctx.sleep_checked(Duration::from_millis(300))?;
                            }

                            if let Some((xg, yg)) = pts_g500 {
                                ctx.adb.click(&ctx.serial, xg, yg);
                                g500_worked = true;
                                ctx.sleep_checked(Duration::from_secs(2))?;

                                // gacha500v1
                                let mut clicked_v1 = false;
                                let mut v1_clicks = 0usize;
                                let mut g500_nocions = false;
                                loop {
                                    ctx.check_abort()?;
                                    if let Some(im1) = ctx.get_screen_capture()? {
                                        if let Some((xv, yv)) = ctx.find_img(&im1, "ch/gacha500v1.png", 0.95) {
                                            if v1_clicks >= 5 {
                                                break;
                                            }
                                            ctx.adb.click(&ctx.serial, xv, yv);
                                            v1_clicks += 1;
                                            clicked_v1 = true;
                                            ctx.sleep_checked(Duration::from_secs(2))?;
                                            continue;
                                        }
                                        if clicked_v1 {
                                            break;
                                        }
                                        if ctx.find_img(&im1, "nocions.bmp", 0.8).is_some() {
                                            ctx.adb.keyevent(&ctx.serial, "4");
                                            ctx.sleep_checked(Duration::from_millis(1500))?;
                                            g500_nocions = true;
                                            break;
                                        }
                                        if ctx.find_img(&im1, "ch/out900.bmp", 0.95).is_some() {
                                            g500_out900 = true;
                                            break;
                                        }
                                        if let Some((xa, ya)) = ctx.find_img(&im1, "ch/gacha500.png", 0.95) {
                                            ctx.adb.click(&ctx.serial, xa, ya);
                                            ctx.sleep_checked(Duration::from_secs(2))?;
                                            continue;
                                        }
                                    }
                                    ctx.sleep_checked(Duration::from_millis(300))?;
                                }

                                // Wait nocions or checkpointgacha
                                while !g500_out900 && !g500_nocions {
                                    ctx.check_abort()?;
                                    if let Some(imw) = ctx.get_screen_capture()? {
                                        if ctx.find_img(&imw, "ch/out900.bmp", 0.95).is_some() {
                                            g500_out900 = true;
                                            break;
                                        }
                                        if ctx.find_img(&imw, "nocions.bmp", 0.8).is_some() {
                                            ctx.adb.keyevent(&ctx.serial, "4");
                                            ctx.sleep_checked(Duration::from_millis(1500))?;
                                            break;
                                        }
                                        if ctx.find_img(&imw, "checkpointgacha.bmp", 0.8).is_some() {
                                            let dl_n = Instant::now() + Duration::from_secs(20);
                                            while Instant::now() < dl_n {
                                                ctx.check_abort()?;
                                                if let Some(imn) = ctx.get_screen_capture()? {
                                                    if let Some((xn, yn)) = ctx.find_img(&imn, "next.bmp", 0.8) {
                                                        ctx.click_next_until_gone(xn, yn, "G500 Next")?;
                                                        break;
                                                    }
                                                }
                                                ctx.sleep_checked(Duration::from_millis(300))?;
                                            }
                                            break;
                                        }
                                    }
                                    ctx.sleep_checked(Duration::from_millis(300))?;
                                }
                            }

                            if g500_out900 {
                                if ctx.cfg.one_gacha500 || ctx.cfg.only_gacha500 {
                                    break;
                                }
                                continue;
                            }
                            if ctx.cfg.one_gacha500 || ctx.cfg.only_gacha500 {
                                if g500_worked {
                                    break;
                                }
                                continue;
                            }
                            continue;
                        }

                        // Custom gacha4 -> gacha5 -> loopgacha1/outloop
                        let mut stop_loop = false;
                        let mut g4_wait = Instant::now();
                        let mut fixg1_seen: Option<Instant> = None;

                        loop {
                            ctx.check_abort()?;
                            if let Some(img) = ctx.get_screen_capture()? {
                                let (Some(img), _) = ctx.check_and_click_fixback(img, false)? else {
                                    continue;
                                };
                                if let Some((xf, yf)) = ctx.find_img(&img, "fixgacha1.bmp", 0.8) {
                                    match fixg1_seen {
                                        None => fixg1_seen = Some(Instant::now()),
                                        Some(t) if t.elapsed() >= Duration::from_secs(10) => {
                                            ctx.adb.click(&ctx.serial, xf, yf);
                                            fixg1_seen = None;
                                            g4_wait = Instant::now();
                                            ctx.sleep_checked(Duration::from_millis(1500))?;
                                            continue;
                                        }
                                        _ => {}
                                    }
                                } else {
                                    fixg1_seen = None;
                                }

                                if g4_wait.elapsed() > Duration::from_secs(8) {
                                    if let Some((nx, ny)) = ctx.find_img(&img, "next.bmp", 0.8) {
                                        ctx.adb.click(&ctx.serial, nx, ny);
                                        ctx.sleep_checked(Duration::from_millis(1500))?;
                                    }
                                    g4_wait = Instant::now();
                                    continue;
                                }

                                if let Some((g4n, x, y)) = ctx.find_any(&img, &["gacha4.bmp", "gacha4v2.bmp"], 0.8) {
                                    let r4 = ctx.click_img_until_gone(
                                        &g4n, x, y, 2.0, Some(40.0), 0.8, "G4-Click", 1.0, 0.0,
                                        &["nocions.bmp", "not-coin.bmp"],
                                    )?;
                                    if r4 == "stop" {
                                        stop_loop = true;
                                    }
                                    break;
                                }
                                if ctx.find_any(&img, &["nocions.bmp", "not-coin.bmp"], 0.8).is_some() {
                                    stop_loop = true;
                                    break;
                                }
                            }
                            ctx.sleep_checked(Duration::from_millis(150))?;
                        }
                        if stop_loop {
                            break;
                        }

                        ctx.sleep_checked(Duration::from_secs(10))?;

                        // gacha5
                        loop {
                            ctx.check_abort()?;
                            if let Some(img) = ctx.get_screen_capture()? {
                                let (Some(img), _) = ctx.check_and_click_fixback(img, false)? else {
                                    continue;
                                };
                                if ctx.find_img(&img, "loopgacha1.bmp", 0.8).is_some() {
                                    break;
                                }
                                if let Some((g5n, x, y)) = ctx.find_any(&img, &["gacha5.bmp", "gacha5v2.bmp"], 0.8) {
                                    let r5 = ctx.click_img_until_gone(
                                        &g5n, x, y, 2.0, Some(40.0), 0.8, "G5-Click", 1.5, 0.0,
                                        &["nocions.bmp", "not-coin.bmp"],
                                    )?;
                                    if r5 == "stop" {
                                        stop_loop = true;
                                    }
                                    break;
                                }
                                if ctx.find_img(&img, "nocions.bmp", 0.8).is_some() {
                                    stop_loop = true;
                                    break;
                                }
                            }
                            ctx.sleep_checked(Duration::from_millis(150))?;
                        }
                        if stop_loop {
                            break;
                        }

                        // loopgacha1 / outloop
                        let mut acted_loop = false;
                        let mut outloop_hit = false;
                        loop {
                            ctx.check_abort()?;
                            if let Some(img) = ctx.get_screen_capture()? {
                                let (Some(img), _) = ctx.check_and_click_fixback(img, false)? else {
                                    continue;
                                };
                                if ctx.find_img(&img, "outloop.bmp", 0.8).is_some()
                                    || ctx.find_img(&img, "nocions.bmp", 0.8).is_some()
                                {
                                    outloop_hit = true;
                                    break;
                                }
                                if let Some((x, y)) = ctx.find_img(&img, "loopgacha1.bmp", 0.8) {
                                    let dl_u = Instant::now() + Duration::from_secs(3);
                                    while Instant::now() < dl_u {
                                        ctx.check_abort()?;
                                        if let Some(imu) = ctx.get_screen_capture()? {
                                            if ctx.find_img(&imu, "unlock-hero1.bmp", 0.8).is_some() {
                                                ctx.adb.keyevent(&ctx.serial, "4");
                                                ctx.sleep_checked(Duration::from_secs(2))?;
                                                break;
                                            }
                                        }
                                        ctx.sleep_checked(Duration::from_millis(500))?;
                                    }
                                    let _ = ctx.click_img_until_gone(
                                        "loopgacha1.bmp", x, y, 0.5, Some(10.0), 0.8, "LoopGacha1", 0.3, 0.0, &[],
                                    )?;
                                    acted_loop = true;
                                    continue;
                                } else if acted_loop {
                                    break;
                                }
                            }
                            ctx.sleep_checked(Duration::from_millis(150))?;
                        }
                        if outloop_hit {
                            break;
                        }
                    }
                } else {
                    // Normal Gacha flow
                    let mut found_g4 = false;
                    let mut hit_nocoin = false;
                    let mut hit_outloop = false;
                    let dl_g4 = Instant::now() + Duration::from_secs(10);
                    while Instant::now() < dl_g4 {
                        ctx.check_abort()?;
                        if let Some(img) = ctx.get_screen_capture()? {
                            let (Some(img), _) = ctx.check_and_click_fixback(img, false)? else {
                                continue;
                            };
                            if ctx.find_img(&img, "outloop.bmp", 0.8).is_some() {
                                hit_outloop = true;
                                break;
                            }
                            if let Some((g4n, x, y)) = ctx.find_any(&img, &["gacha4.bmp", "gacha4v2.bmp"], 0.8) {
                                let r4 = ctx.click_img_until_gone(
                                    &g4n, x, y, 2.0, Some(40.0), 0.8, "G4-Click", 1.0, 0.0,
                                    &["nocions.bmp", "not-coin.bmp"],
                                )?;
                                if r4 == "stop" {
                                    hit_nocoin = true;
                                } else {
                                    found_g4 = true;
                                }
                                break;
                            }
                            if ctx.find_any(&img, &["nocions.bmp", "not-coin.bmp"], 0.8).is_some() {
                                hit_nocoin = true;
                                break;
                            }
                        }
                        ctx.sleep_checked(Duration::from_millis(150))?;
                    }

                    if !hit_nocoin && !hit_outloop {
                        ctx.sleep_checked(Duration::from_secs(10))?;
                        loop {
                            ctx.check_abort()?;
                            if let Some(img) = ctx.get_screen_capture()? {
                                let (Some(img), _) = ctx.check_and_click_fixback(img, false)? else {
                                    continue;
                                };
                                if ctx.find_img(&img, "outloop.bmp", 0.8).is_some()
                                    || ctx.find_img(&img, "nocions.bmp", 0.8).is_some()
                                {
                                    found_g4 = false;
                                    break;
                                }
                                if ctx.find_img(&img, "checkpointgacha.bmp", 0.8).is_some() {
                                    found_g4 = true;
                                    break;
                                }
                                if let Some((g5n, x, y)) = ctx.find_any(&img, &["gacha5.bmp", "gacha5v2.bmp"], 0.8) {
                                    let r5 = ctx.click_img_until_gone(
                                        &g5n, x, y, 2.0, Some(40.0), 0.8, "G5-Click", 1.5, 0.0,
                                        &["nocions.bmp", "not-coin.bmp"],
                                    )?;
                                    found_g4 = r5 != "stop";
                                    break;
                                }
                            }
                            ctx.sleep_checked(Duration::from_millis(150))?;
                        }
                    }

                    if found_g4 && !ctx.cfg.noscan {
                        let dl_ocr = Instant::now() + Duration::from_secs(60);
                        while Instant::now() < dl_ocr {
                            ctx.check_abort()?;
                            if let Some(img) = ctx.get_screen_capture()? {
                                if ctx.find_img(&img, "checkpointgacha.bmp", 0.8).is_some() {
                                    ctx.sleep_checked(Duration::from_millis(1200))?;
                                    if let Some(im2) = ctx.get_screen_capture()? {
                                        let text = read_screen_text(
                                            &im2,
                                            Some(Region { x: 68, y: 28, w: 579, h: 57 }),
                                            &ctx.serial,
                                            ctx.cfg.debug_ocr,
                                        );
                                        for h in &ctx.cfg.hero_list {
                                            if is_hero_match(h, &text) {
                                                gacha_hero_found = Some(h.trim().to_string());
                                                break;
                                            }
                                        }
                                    }
                                    break;
                                }
                                if ctx.find_img(&img, "nocions.bmp", 0.8).is_some() {
                                    break;
                                }
                            }
                            ctx.sleep_checked(Duration::from_secs(1))?;
                        }
                    }
                }
                Ok(())
            })();

            match attempt {
                Ok(()) => break,
                Err(FlowAbort::ResetGacha(_)) => {
                    ctx.sleep_checked(Duration::from_secs(1))?;
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    })();

    ctx.in_gacha = false;
    ctx.gacha_backhome_seen = None;
    res?;
    Ok(gacha_hero_found)
}

// ═════════════════════════════════════════════════════════════════════════════
// 5. GACHA FREE
// ═════════════════════════════════════════════════════════════════════════════
fn check_unlock_before_next(ctx: &mut WorkerCtx) -> FlowResult<bool> {
    let dl = Instant::now() + Duration::from_secs(8);
    while Instant::now() < dl {
        ctx.check_abort()?;
        if let Some(img) = ctx.get_screen_capture()? {
            if ctx.find_img(&img, "unlock-hero1.bmp", 0.8).is_some() {
                ctx.adb.keyevent(&ctx.serial, "4");
                ctx.sleep_checked(Duration::from_secs(2))?;
                return Ok(true);
            }
        }
        ctx.sleep_checked(Duration::from_millis(500))?;
    }
    Ok(false)
}

pub fn run_gacha_free(
    ctx: &mut WorkerCtx,
    file_path: &Path,
    original_name: &str,
    coin_prefix_in: Option<&str>,
) -> FlowResult<()> {
    ctx.log("Gacha Free sequence started...", Some("GachaFree"), Some("working"));
    let mut coin_prefix: Option<String> = coin_prefix_in.map(String::from);

    // 1. gacha1 -> gacha2
    for i in 1..=2 {
        let name = format!("gacha{}.bmp", i);
        let dl = if i == 1 { None } else { Some(Instant::now() + Duration::from_secs(30)) };
        let mut no_find_since = Instant::now();
        while dl.map(|d| Instant::now() < d).unwrap_or(true) {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if let Some((x, y)) = ctx.find_img(&img, &name, 0.8) {
                    if i == 2 {
                        let _ = ctx.click_img_until_gone(
                            &name, x, y, 3.0, Some(60.0), 0.8, "gacha2", 1.5, 0.0, &[],
                        )?;
                        let _ = ctx.find_and_click_optional("ad-rewardfix1.bmp", 5.0, "ad-reward")?;
                    } else {
                        let _ = ctx.click_img_until_gone(
                            &name, x, y, 3.0, Some(60.0), 0.8, "gacha1", 1.5, 2.5, &[],
                        )?;
                    }
                    ctx.sleep_checked(Duration::from_millis(1200))?;
                    break;
                } else if i == 1 && no_find_since.elapsed() >= Duration::from_secs(20) {
                    for _ in 0..5 {
                        ctx.check_abort()?;
                        if let Some(imf) = ctx.get_screen_capture()? {
                            if let Some((xf, yf)) = ctx.find_img(&imf, "fixcode.bmp", 0.9) {
                                ctx.adb.click(&ctx.serial, xf, yf);
                                ctx.sleep_checked(Duration::from_millis(600))?;
                                continue;
                            }
                        }
                        break;
                    }
                    no_find_since = Instant::now();
                }
            }
            ctx.sleep_checked(Duration::from_millis(300))?;
        }
    }

    let target_cfg = parse_hero_config(&ctx.cfg.list_find_hero);
    let mut raw_found_heroes: Vec<String> = Vec::new();
    let mut end_swip = false;
    let mut end_gf = false;
    let mut bgf_swipe_mode = false;
    let check_nocoin_free = ctx.cfg.gacha_free && ctx.cfg.find_hero;
    let loops = ctx.cfg.gacha_free_loops.max(1);

    for loop_num in 1..=loops {
        if end_swip || end_gf {
            break;
        }
        ctx.log(
            &format!("GachaFree Loop {}/{}", loop_num, loops),
            Some(&format!("Free {}/{}", loop_num, loops)),
            Some("working"),
        );

        if bgf_swipe_mode {
            ctx.adb.swipe(&ctx.serial, 618, 308, 54, 306, 3000);
            ctx.sleep_checked(Duration::from_secs(2))?;
            continue;
        }

        let mut found_free = false;
        let mut miss = 0usize;
        let mut bgf_skipped = false;
        let mut endswip_seen: Option<Instant> = None;
        let mut next_seen: Option<Instant> = None;
        let mut nocoin_handled = false;

        while miss < loops {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                // backgachafree
                if ctx.find_img(&img, "backgachafree.bmp", 0.95).is_some() {
                    let dl_b = Instant::now() + Duration::from_secs(10);
                    while Instant::now() < dl_b {
                        ctx.check_abort()?;
                        if let Some(imb) = ctx.get_screen_capture()? {
                            if let Some((xb, yb)) = ctx.find_img(&imb, "backgachafree1.bmp", 0.95) {
                                ctx.adb.click(&ctx.serial, xb, yb);
                                ctx.sleep_checked(Duration::from_secs(1))?;
                                ctx.adb.swipe(&ctx.serial, 618, 308, 54, 306, 3000);
                                ctx.sleep_checked(Duration::from_secs(2))?;
                                bgf_skipped = true;
                                bgf_swipe_mode = true;
                                break;
                            }
                        }
                        ctx.sleep_checked(Duration::from_millis(300))?;
                    }
                    if bgf_skipped {
                        break;
                    }
                }

                if ctx.find_img(&img, "endgachafree1.bmp", 0.95).is_some() {
                    end_gf = true;
                    break;
                }
                if check_nocoin_free {
                    if ctx.find_img(&img, "no-coingachafree1.bmp", 0.95).is_some() {
                        if !nocoin_handled {
                            ctx.adb.keyevent(&ctx.serial, "4");
                            nocoin_handled = true;
                            ctx.sleep_checked(Duration::from_millis(1500))?;
                            continue;
                        }
                    } else {
                        nocoin_handled = false;
                    }
                }

                if ctx.find_img(&img, "endswip.bmp", 0.8).is_some() {
                    match endswip_seen {
                        None => endswip_seen = Some(Instant::now()),
                        Some(t) if t.elapsed() >= Duration::from_secs(5) => {
                            end_swip = true;
                            break;
                        }
                        _ => {}
                    }
                } else {
                    endswip_seen = None;
                }

                if ctx.find_img(&img, "next.bmp", 0.8).is_some() {
                    match next_seen {
                        None => next_seen = Some(Instant::now()),
                        Some(t) if t.elapsed() >= Duration::from_secs(10) => {
                            let dl_n = Instant::now() + Duration::from_secs(15);
                            while Instant::now() < dl_n {
                                if let Some(imn) = ctx.get_screen_capture()? {
                                    if let Some((xn, yn)) = ctx.find_img(&imn, "next.bmp", 0.8) {
                                        ctx.adb.click(&ctx.serial, xn, yn);
                                        ctx.sleep_checked(Duration::from_millis(800))?;
                                        continue;
                                    }
                                }
                                break;
                            }
                            next_seen = None;
                            miss = 0;
                            continue;
                        }
                        _ => {}
                    }
                } else {
                    next_seen = None;
                }

                if let Some((x, y)) = ctx.find_img(&img, "gachafree1.bmp", 0.95) {
                    let _ = ctx.click_img_until_gone(
                        "gachafree1.bmp", x, y, 0.8, Some(15.0), 0.95, "Free1", 0.8, 0.0, &[],
                    )?;
                    found_free = true;
                    break;
                }
            }
            miss += 1;
            ctx.adb.swipe(&ctx.serial, 618, 308, 54, 306, 3000);
            ctx.sleep_checked(Duration::from_secs(2))?;
        }

        if bgf_skipped {
            continue;
        }
        if !found_free {
            break;
        }

        // gachafree2
        let mut dl_gf2 = Instant::now() + Duration::from_secs(15);
        let mut clicked_gf2 = false;
        let mut nocoin_gf2 = false;
        while Instant::now() < dl_gf2 {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if ctx.find_img(&img, "endgachafree1.bmp", 0.95).is_some() {
                    end_gf = true;
                    break;
                }
                if check_nocoin_free && !clicked_gf2 && ctx.find_img(&img, "no-coingachafree1.bmp", 0.95).is_some() {
                    ctx.adb.keyevent(&ctx.serial, "4");
                    ctx.sleep_checked(Duration::from_millis(1500))?;
                    nocoin_gf2 = true;
                    break;
                }
                if let Some((x, y)) = ctx.find_img(&img, "gachafree2.bmp", 0.95) {
                    ctx.adb.click(&ctx.serial, x, y);
                    ctx.sleep_checked(Duration::from_millis(800))?;
                    clicked_gf2 = true;
                    dl_gf2 = Instant::now() + Duration::from_secs(10);
                } else if clicked_gf2 {
                    break;
                }
            }
            ctx.sleep_checked(Duration::from_millis(300))?;
        }
        if end_gf {
            break;
        }
        if nocoin_gf2 {
            continue;
        }
        if !clicked_gf2 {
            ctx.adb.force_stop(&ctx.serial);
            if file_path.is_file() {
                let dest = Path::new(FILE_ERROR_DIR).join(export_final_name(
                    file_path, original_name, ctx.cfg.check_coin, None,
                ));
                let _ = save_result(file_path, &dest);
            }
            ctx.state.fail_count.fetch_add(1, Ordering::Relaxed);
            ctx.state.file_queue.release(original_name);
            return Ok(());
        }

        // SKIPANIMATION
        if ctx.cfg.skip_animation {
            let tapping = Arc::new(AtomicBool::new(true));
            let t_flag = Arc::clone(&tapping);
            let adb_c = ctx.adb.clone();
            let ser_c = ctx.serial.clone();
            let tap_handle = std::thread::spawn(move || {
                for _ in 0..20 {
                    if !t_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let _ = adb_c.shell(
                        &ser_c,
                        "for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do input tap 611 129; done",
                    );
                }
            });

            let skip_dl = Instant::now() + Duration::from_secs(30);
            while Instant::now() < skip_dl {
                if let Err(e) = ctx.check_abort() {
                    tapping.store(false, Ordering::Relaxed);
                    let _ = tap_handle.join();
                    return Err(e);
                }
                if let Some(im_s) = ctx.fast_screencap() {
                    if let Some((mut xs, mut ys)) = ctx.find_img(&im_s, "skiphero.bmp", 0.8) {
                        tapping.store(false, Ordering::Relaxed);
                        loop {
                            ctx.check_abort()?;
                            ctx.adb.click(&ctx.serial, xs, ys);
                            ctx.sleep_checked(Duration::from_millis(200))?;
                            if let Some(imc) = ctx.fast_screencap() {
                                if let Some((nx, ny)) = ctx.find_img(&imc, "skiphero.bmp", 0.8) {
                                    xs = nx;
                                    ys = ny;
                                    continue;
                                }
                            }
                            break;
                        }
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            tapping.store(false, Ordering::Relaxed);
            let _ = tap_handle.join();
        }

        // OCR if !noscan
        if !ctx.cfg.noscan {
            let dl_cp = Instant::now() + Duration::from_secs(45);
            while Instant::now() < dl_cp {
                ctx.check_abort()?;
                if let Some(img) = ctx.get_screen_capture()? {
                    if ctx.find_img(&img, "checkpointgacha.bmp", 0.8).is_some() {
                        let c_start = Instant::now();
                        while c_start.elapsed() < Duration::from_secs(15) {
                            ctx.check_abort()?;
                            ctx.adb.click(&ctx.serial, 478, 320);
                            ctx.sleep_checked(Duration::from_millis(300))?;
                            if let Some(imc) = ctx.get_screen_capture()? {
                                if let Some((xf, yf)) = ctx.find_img(&imc, "fixlocked.bmp", 0.8) {
                                    ctx.adb.click(&ctx.serial, xf, yf);
                                    ctx.sleep_checked(Duration::from_millis(800))?;
                                    continue;
                                }
                                if ctx.find_img(&imc, "checkpointgacha1.bmp", 0.8).is_some() {
                                    break;
                                }
                            }
                        }
                        break;
                    }
                }
                ctx.sleep_checked(Duration::from_millis(300))?;
            }

            let dl_cp1 = Instant::now() + Duration::from_secs(30);
            while Instant::now() < dl_cp1 {
                ctx.check_abort()?;
                if let Some(img) = ctx.get_screen_capture()? {
                    if ctx.find_img(&img, "checkpointgacha1.bmp", 0.8).is_some() {
                        ctx.sleep_checked(Duration::from_millis(800))?;
                        if let Some(im2) = ctx.get_screen_capture()? {
                            let text = read_screen_text(
                                &im2,
                                Some(Region { x: 68, y: 28, w: 579, h: 57 }),
                                &ctx.serial,
                                ctx.cfg.debug_ocr,
                            );
                            for (h, _) in &target_cfg {
                                if is_hero_match(h, &text) {
                                    raw_found_heroes.push(h.clone());
                                }
                            }
                        }
                        break;
                    }
                }
                ctx.sleep_checked(Duration::from_millis(300))?;
            }

            let dl_so = Instant::now() + Duration::from_secs(15);
            while Instant::now() < dl_so {
                ctx.check_abort()?;
                if let Some(img) = ctx.get_screen_capture()? {
                    if let Some((x, y)) = ctx.find_img(&img, "scanout.bmp", 0.8) {
                        ctx.adb.click(&ctx.serial, x, y);
                        ctx.sleep_checked(Duration::from_millis(1200))?;
                        break;
                    }
                }
                ctx.sleep_checked(Duration::from_millis(300))?;
            }
        }

        // Wait next.bmp
        let mut unlock_checked = false;
        let dl_next = if ctx.cfg.noscan {
            None
        } else {
            Some(Instant::now() + Duration::from_secs(15))
        };
        while dl_next.map(|d| Instant::now() < d).unwrap_or(true) {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if let Some((x, y)) = ctx.find_img(&img, "next.bmp", 0.8) {
                    if !unlock_checked {
                        let _ = check_unlock_before_next(ctx)?;
                        unlock_checked = true;
                        continue;
                    }
                    ctx.adb.click(&ctx.serial, x, y);
                    ctx.sleep_checked(Duration::from_millis(1200))?;
                    break;
                }
            }
            ctx.sleep_checked(Duration::from_millis(300))?;
        }
    }

    if ctx.cfg.gacha_check {
        ctx.navigate_home()?;
        if ctx.cfg.check_coin {
            if let Some(nc) = ctx.scan_coin_number(60)? {
                coin_prefix = Some(nc);
            }
        }
        return run_find_hero(ctx, file_path, original_name, coin_prefix.as_deref());
    }

    if ctx.cfg.check_coin {
        if end_gf {
            if let Some(im) = ctx.get_screen_capture()? {
                if ctx.find_img(&im, "endgachafree1.bmp", 0.95).is_some() {
                    ctx.adb.keyevent(&ctx.serial, "4");
                    ctx.sleep_checked(Duration::from_millis(1500))?;
                }
            }
        }
        ctx.navigate_home()?;
        if let Some(nc) = ctx.scan_coin_number(60)? {
            coin_prefix = Some(nc);
        }
    }

    ctx.adb.force_stop(&ctx.serial);
    ctx.sleep_checked(Duration::from_secs(1))?;

    let clean_orig = export_base_name(file_path, original_name);
    let (dest_dir, mut final_name) = if ctx.cfg.noscan {
        (PathBuf::from(FAST_RANDOM_DIR), clean_orig)
    } else if !raw_found_heroes.is_empty() {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for h in raw_found_heroes {
            *counts.entry(h).or_insert(0) += 1;
        }
        let mut found: Vec<String> = Vec::new();
        for (h, req) in &target_cfg {
            if let Some(&cnt) = counts.get(h) {
                if cnt >= *req {
                    let disp = ctx.cfg.hero_export_name(h);
                    ctx.state.record_hero(&disp);
                    if cnt > 1 {
                        found.push(format!("{}x{}", disp, cnt));
                    } else {
                        found.push(disp);
                    }
                }
            }
        }
        if !found.is_empty() {
            let sub = if found.len() >= 3 {
                "hero3"
            } else if found.len() == 2 {
                "hero2"
            } else {
                "hero1"
            };
            (PathBuf::from(BACKUP_ID_DIR).join(sub), format!("{}+{}", found.join("+"), clean_orig))
        } else {
            (PathBuf::from(RANDOM_FAIL_DIR), clean_orig)
        }
    } else {
        (PathBuf::from(RANDOM_FAIL_DIR), clean_orig)
    };

    final_name = carry_coin_tag(&final_name, ctx.cfg.check_coin, coin_prefix.as_deref());
    if file_path.is_file() {
        let _ = save_result(file_path, &dest_dir.join(&final_name));
    }
    ctx.state.success_count.fetch_add(1, Ordering::Relaxed);
    ctx.state.file_queue.release(original_name);
    Ok(())
}

// ═════════════════════════════════════════════════════════════════════════════
// 6. FIND HERO & CHECK COIN & GACHA+FIND
// ═════════════════════════════════════════════════════════════════════════════
pub fn gacha_find_navigate_then_find_hero(
    ctx: &mut WorkerCtx,
    file_path: &Path,
    original_name: &str,
    coin_prefix_in: Option<&str>,
) -> FlowResult<()> {
    let mut coin_prefix = coin_prefix_in.map(String::from);

    // 1. Check next.bmp (8s)
    let dl = Instant::now() + Duration::from_secs(8);
    while Instant::now() < dl {
        ctx.check_abort()?;
        if let Some(img) = ctx.get_screen_capture()? {
            if let Some((x, y)) = ctx.find_img(&img, "next.bmp", 0.8) {
                let _ = ctx.click_img_until_gone(
                    "next.bmp", x, y, 3.0, None, 0.8, "Next Check", 1.5, 0.0, &[],
                )?;
                break;
            }
        }
        ctx.sleep_checked(Duration::from_millis(300))?;
    }

    // 2. Back spam until cancel.bmp
    loop {
        ctx.check_abort()?;
        ctx.adb.keyevent(&ctx.serial, "4");
        ctx.sleep_checked(Duration::from_millis(600))?;
        let img = match ctx.get_screen_capture() {
            Ok(im) => im,
            Err(FlowAbort::ResetGacha(_)) => continue,
            Err(e) => return Err(e),
        };
        if let Some(ref frame) = img {
            if let Some((xc, yc)) = ctx.find_img(frame, "cancel.bmp", 0.8) {
                ctx.click_cancel_until_gone(xc, yc, "Cancel OK")?;
                break;
            }
        }
    }

    if ctx.cfg.check_coin {
        if let Some(nc) = ctx.scan_coin_number(60)? {
            coin_prefix = Some(nc);
        }
    }
    run_find_hero(ctx, file_path, original_name, coin_prefix.as_deref())
}

fn check_fixteam(ctx: &mut WorkerCtx, img: &crate::vision::ScreenFrame) -> FlowResult<bool> {
    if ctx.find_img(img, "fixteam.bmp", 0.95).is_some() {
        ctx.log("fixteam.bmp -> Back spam until cancel", Some("Fix Team"), None);
        let dl = Instant::now() + Duration::from_secs(60);
        while Instant::now() < dl {
            ctx.check_abort()?;
            ctx.adb.keyevent(&ctx.serial, "4");
            ctx.sleep_checked(Duration::from_secs(1))?;
            if let Some(imc) = ctx.get_screen_capture()? {
                if let Some((xc, yc)) = ctx.find_img(&imc, "cancel.bmp", 0.8) {
                    ctx.click_cancel_until_gone(xc, yc, "Fix Team")?;
                    return Ok(true);
                }
            }
        }
        ctx.adb.force_stop(&ctx.serial);
        return Err(FlowAbort::Reset("fixteam timeout".to_string()));
    }
    Ok(false)
}

pub fn run_find_hero(
    ctx: &mut WorkerCtx,
    file_path: &Path,
    original_name: &str,
    coin_prefix: Option<&str>,
) -> FlowResult<()> {
    ctx.in_findhero = true;
    ctx.unlock_hero_seen = None;
    ctx.disable_fixout = true;
    ctx.log("Find Hero sequence started...", Some("Find Hero"), Some("working"));

    // 1. fin1 -> fin5
    let nav1 = [
        ("fin1.bmp", "fin2.bmp"),
        ("fin2.bmp", "fin3.bmp"),
        ("fin3.bmp", "fin4.bmp"),
        ("fin4.bmp", "fin5.bmp"),
        ("fin5.bmp", "fin6.bmp"),
    ];
    for (curr, next) in nav1 {
        let mut last_click = Instant::now() - Duration::from_secs(10);
        let mut step_start = Instant::now();
        let mut fixfind_seen: Option<Instant> = None;

        loop {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if check_fixteam(ctx, &img)? {
                    continue;
                }
                let fin1_vis = curr == "fin1.bmp" && ctx.find_img(&img, curr, 0.95).is_some();
                if !fin1_vis && ctx.find_img(&img, next, 0.95).is_some() {
                    break;
                }
                if curr == "fin1.bmp" && step_start.elapsed() >= Duration::from_secs(10) {
                    back_until_cancel(ctx, "fin1 Rescue")?;
                    step_start = Instant::now();
                    continue;
                }
                if curr == "fin5.bmp" {
                    if ctx.find_img(&img, "fixfind.bmp", 0.95).is_some() {
                        match fixfind_seen {
                            None => fixfind_seen = Some(Instant::now()),
                            Some(t) if t.elapsed() >= Duration::from_secs(15) => break,
                            _ => {}
                        }
                    } else {
                        fixfind_seen = None;
                    }
                    if ctx.find_img(&img, "fixfinv2.bmp", 0.95).is_some() {
                        if let Some((xo, yo)) = ctx.find_img(&img, "fixout.bmp", 0.95) {
                            ctx.adb.click(&ctx.serial, xo, yo);
                            ctx.sleep_checked(Duration::from_secs(1))?;
                        }
                        break;
                    }
                }
                if let Some((x, y)) = ctx.find_img(&img, curr, 0.95) {
                    let iv = if curr == "fin1.bmp" { 500 } else { 5000 };
                    if last_click.elapsed() >= Duration::from_millis(iv) {
                        ctx.adb.click(&ctx.serial, x, y);
                        last_click = Instant::now();
                        if curr == "fin2.bmp" {
                            let _ = ctx.find_and_click_optional("fixfindnew.png", 10.0, "fixfindnew")?;
                        }
                    }
                }
            }
            ctx.sleep_checked(Duration::from_millis(500))?;
        }
    }

    // 2. fin6 -> fin9 -> swipe -> pos1 -> pos2 -> fin13
    loop {
        let nav2 = [
            ("fin6.bmp", "fin7.bmp"),
            ("fin7.bmp", "fin8.bmp"),
            ("fin8.bmp", "fin9.bmp"),
        ];
        for (curr, next) in nav2 {
            let mut last_click = Instant::now() - Duration::from_secs(10);
            loop {
                ctx.check_abort()?;
                if let Some(img) = ctx.get_screen_capture()? {
                    if check_fixteam(ctx, &img)? {
                        continue;
                    }
                    if ctx.find_img(&img, next, 0.95).is_some() {
                        break;
                    }
                    if let Some((x, y)) = ctx.find_img(&img, curr, 0.95) {
                        if last_click.elapsed() >= Duration::from_secs(5) {
                            ctx.adb.click(&ctx.serial, x, y);
                            last_click = Instant::now();
                        }
                    }
                }
                ctx.sleep_checked(Duration::from_millis(500))?;
            }
        }

        // fin9 -> verify.png
        loop {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if check_fixteam(ctx, &img)? {
                    continue;
                }
                if ctx.find_img(&img, "verify.png", 0.9).is_some() {
                    break;
                }
                if let Some((x, y)) = ctx.find_img(&img, "fin9.bmp", 0.95) {
                    ctx.adb.click(&ctx.serial, x, y);
                    ctx.sleep_checked(Duration::from_secs(3))?;
                    if let Some(ima) = ctx.get_screen_capture()? {
                        if ctx.find_img(&ima, "verify.png", 0.9).is_some() {
                            break;
                        }
                    }
                }
            }
            ctx.sleep_checked(Duration::from_millis(500))?;
        }

        ctx.adb.swipe(&ctx.serial, 529, 360, 536, 161, 2000);
        ctx.sleep_checked(Duration::from_secs(10))?;

        let mut need_restart = false;
        for &(px, py, req_v) in &[(329, 274, 2usize), (319, 338, 3usize)] {
            let mut fixfind_seen: Option<Instant> = None;
            loop {
                ctx.check_abort()?;
                ctx.adb.click(&ctx.serial, px, py);
                let dl = Instant::now() + Duration::from_secs(5);
                let mut verified = false;
                while Instant::now() < dl {
                    ctx.check_abort()?;
                    if let Some(img) = ctx.get_screen_capture()? {
                        if ctx.find_img(&img, "fixfind.bmp", 0.95).is_some() {
                            match fixfind_seen {
                                None => fixfind_seen = Some(Instant::now()),
                                Some(t) if t.elapsed() >= Duration::from_secs(15) => {
                                    need_restart = true;
                                    break;
                                }
                                _ => {}
                            }
                        } else {
                            fixfind_seen = None;
                        }
                        if ctx.find_img(&img, "fixfinv2.bmp", 0.95).is_some() {
                            if let Some((xo, yo)) = ctx.find_img(&img, "fixout.bmp", 0.95) {
                                ctx.adb.click(&ctx.serial, xo, yo);
                                ctx.sleep_checked(Duration::from_secs(1))?;
                            }
                            need_restart = true;
                            break;
                        }
                        let v_pts = ctx.find_img_all(&img, "verify.png", 0.9);
                        if v_pts.len() >= req_v {
                            verified = true;
                            break;
                        }
                    }
                    ctx.sleep_checked(Duration::from_millis(500))?;
                }
                if need_restart || verified {
                    break;
                }
            }
            if need_restart {
                break;
            }
            ctx.sleep_checked(Duration::from_millis(2500))?;
        }
        if need_restart {
            continue;
        }

        // fin13
        loop {
            ctx.check_abort()?;
            if let Some(img) = ctx.get_screen_capture()? {
                if check_fixteam(ctx, &img)? {
                    continue;
                }
                if let Some((x, y)) = ctx.find_img(&img, "fin13.bmp", 0.95) {
                    let _ = ctx.click_img_until_gone(
                        "fin13.bmp", x, y, 10.0, Some(90.0), 0.95, "fin13", 2.5, 0.0, &[],
                    )?;
                    break;
                }
            }
            ctx.sleep_checked(Duration::from_millis(500))?;
        }
        break;
    }

    // 3. Wait checkpointfind (45s)
    let dl_cp = Instant::now() + Duration::from_secs(45);
    while Instant::now() < dl_cp {
        ctx.check_abort()?;
        if let Some(img) = ctx.get_screen_capture()? {
            if ctx.find_img(&img, "checkpointfind.bmp", 0.8).is_some() {
                break;
            }
        }
        ctx.sleep_checked(Duration::from_secs(1))?;
    }
    ctx.sleep_checked(Duration::from_secs(3))?;

    // 4. Scan heroes (FIND_IMG or 3-lock OCR)
    let mut found_heroes: Vec<String> = Vec::new();
    if ctx.cfg.find_img {
        for pass in 1..=2 {
            if let Some(img) = ctx.get_screen_capture()? {
                found_heroes = scan_find_img(&img, &ctx.cfg);
                if !found_heroes.is_empty() {
                    break;
                }
            }
            if pass == 1 {
                ctx.sleep_checked(Duration::from_secs(2))?;
            }
        }
    } else {
        let target_list = if !ctx.cfg.list_find_hero.is_empty() {
            ctx.cfg.list_find_hero.clone()
        } else {
            ctx.cfg.hero_list.clone()
        };
        let target_cfg = parse_hero_config(&target_list);
        let regions = [
            Region { x: 154, y: 134, w: 679, h: 39 },
            Region { x: 156, y: 249, w: 646, h: 34 },
            Region { x: 157, y: 360, w: 658, h: 34 },
        ];
        for pass in 1..=2 {
            found_heroes.clear();
            if let Some(img) = ctx.get_screen_capture()? {
                let mut extar_cache: HashMap<String, Option<Option<String>>> = HashMap::new();
                let mut counts: HashMap<String, usize> = HashMap::new();
                for r in regions {
                    let text = read_screen_text(&img, Some(r), &ctx.serial, ctx.cfg.debug_ocr);
                    let mut lock_matches: HashSet<String> = HashSet::new();
                    for (h, _) in &target_cfg {
                        if is_hero_match(h, &text) {
                            let ok = extar_img_confirm(
                                &img,
                                h,
                                &ctx.cfg,
                                &ctx.templates,
                                &mut ctx.pos_cache,
                                &mut extar_cache,
                            );
                            if ok.is_some() {
                                lock_matches.insert(h.clone());
                            }
                        }
                    }
                    for m in lock_matches {
                        *counts.entry(m).or_insert(0) += 1;
                    }
                }
                for (h, req) in &target_cfg {
                    if let Some(&cnt) = counts.get(h) {
                        if cnt >= *req {
                            let ckey = h.trim().to_ascii_lowercase();
                            let disp = extar_cache
                                .get(&ckey)
                                .and_then(|o| o.as_ref())
                                .and_then(|inner| inner.clone())
                                .unwrap_or_else(|| ctx.cfg.hero_export_name(h));
                            if cnt > 1 {
                                found_heroes.push(format!("{}x{}", disp, cnt));
                            } else {
                                found_heroes.push(disp);
                            }
                        }
                    }
                }
                if !found_heroes.is_empty() {
                    break;
                }
            }
            if pass == 1 {
                ctx.sleep_checked(Duration::from_secs(2))?;
            }
        }
    }

    // 5. Shutdown & Move
    ctx.adb.force_stop(&ctx.serial);
    ctx.sleep_checked(Duration::from_secs(1))?;
    let clean_orig = export_base_name(file_path, original_name);

    let (dest_dir, mut final_name) = if !found_heroes.is_empty() {
        let sub = if found_heroes.len() >= 3 {
            "hero3"
        } else if found_heroes.len() == 2 {
            "hero2"
        } else {
            "hero1"
        };
        for h in &found_heroes {
            ctx.state.record_hero(h);
        }
        let prefix = found_heroes.join("+");
        ctx.log(&format!("MATCH: {}", prefix), Some(&prefix), Some("working"));
        (PathBuf::from(FOUND_HERO_DIR).join(sub), format!("{}+{}", prefix, clean_orig))
    } else {
        ctx.log("No hero match -> no-hero", Some("No Match"), None);
        (PathBuf::from(NO_HERO_DIR), clean_orig)
    };

    final_name = carry_coin_tag(&final_name, ctx.cfg.check_coin, coin_prefix);
    if file_path.is_file() {
        ctx.sleep_checked(Duration::from_secs(1))?;
        let _ = save_result(file_path, &dest_dir.join(&final_name));
    }
    ctx.state.success_count.fetch_add(1, Ordering::Relaxed);
    ctx.state.file_queue.release(original_name);
    Ok(())
}

pub fn run_check_coin(
    ctx: &mut WorkerCtx,
    file_path: &Path,
    original_name: &str,
    coin_prefix_in: Option<&str>,
) -> FlowResult<()> {
    let coin = match coin_prefix_in {
        Some(c) if !c.is_empty() => Some(c.to_string()),
        _ => ctx.scan_coin_number(60)?,
    };
    ctx.adb.force_stop(&ctx.serial);
    ctx.sleep_checked(Duration::from_secs(1))?;
    let final_name = export_final_name(file_path, original_name, true, coin.as_deref());
    if file_path.is_file() {
        let _ = save_result(file_path, &Path::new(CHECK_COIN_DIR).join(&final_name));
    }
    ctx.log(&format!("CheckCoin -> {}", final_name), Some("Coin Done"), Some("working"));
    ctx.state.success_count.fetch_add(1, Ordering::Relaxed);
    ctx.state.file_queue.release(original_name);
    Ok(())
}
