//! Programmatic 1990s GIF89a graphics generator with zero external asset files:
//!
//!   - Portal masthead logos (`/yahoo.gif`, `msn.gif`, `prodigy.gif`, `aol.gif`, `mindscape.gif`)
//!   - 7-segment green LED odometer hit counter (`/cgi-bin/counter.gif`)
//!   - Classic `88x31` beveled micro-banners (`/badges/*.gif`)
//!   - `16x16` directory & weather icons (`folder.gif`, `doc.gif`, `sun.gif`, `cloud.gif`, `rain.gif`)

use std::io::Cursor;

use image::codecs::gif::GifEncoder;
use image::{Rgba, RgbaImage};

/// Serve one of the 12 authentic 1998 archived GIF graphics embedded directly in the binary.
pub fn render_embedded_asset_gif(name: &str) -> Option<Vec<u8>> {
    let bytes: &[u8] = match name.trim().to_ascii_lowercase().as_str() {
        "hm03_ban_tl" => include_bytes!("../assets/hm03_ban_tl.gif"),
        "hm03_ban_l_on" => include_bytes!("../assets/hm03_ban_l_on.gif"),
        "hm03_ban_l_off" => include_bytes!("../assets/hm03_ban_l_off.gif"),
        "hm03_tab_tl_on" => include_bytes!("../assets/hm03_tab_tl_on.gif"),
        "hm03_tab_tl_off" => include_bytes!("../assets/hm03_tab_tl_off.gif"),
        "hm03_tab_t_on" => include_bytes!("../assets/hm03_tab_t_on.gif"),
        "hm03_tab_t_off" => include_bytes!("../assets/hm03_tab_t_off.gif"),
        "hm03_tab_m_on" => include_bytes!("../assets/hm03_tab_m_on.gif"),
        "hm03_tab_tile_on" => include_bytes!("../assets/hm03_tab_tile_on.gif"),
        "hm03_tab_tile_off" => include_bytes!("../assets/hm03_tab_tile_off.gif"),
        "hm03_tab_corner_on" => include_bytes!("../assets/hm03_tab_corner_on.gif"),
        "hm03_tab_corner_off" => include_bytes!("../assets/hm03_tab_corner_off.gif"),
        "hm03_tab_m_off" => include_bytes!("../assets/hm03_tab_m_off.gif"),
        "hm03_tab_r_on-off" => include_bytes!("../assets/hm03_tab_r_on-off.gif"),
        "hm03_tab_r_off-on" => include_bytes!("../assets/hm03_tab_r_off-on.gif"),
        "hm03_tab_r_off" => include_bytes!("../assets/hm03_tab_r_off.gif"),
        "hm03_tab_r_on" => include_bytes!("../assets/hm03_tab_r_on.gif"),
        "hm03_tab_write_off" => include_bytes!("../assets/hm03_tab_write_off.gif"),
        "hm03_tab_write_on" => include_bytes!("../assets/hm03_tab_write_on.gif"),
        "hm03_tab_rb" => include_bytes!("../assets/hm03_tab_rb.gif"),
        "hm03_folder_online_on" => include_bytes!("../assets/hm03_folder_online_on.gif"),
        "hm03_folder_online_off" => include_bytes!("../assets/hm03_folder_online_off.gif"),
        "hm03_newmsg_unmarked" => include_bytes!("../assets/hm03_newmsg_unmarked.gif"),
        "hm03_head_grad_left" => include_bytes!("../assets/hm03_head_grad_left.gif"),
        "hm03_head_grad_right" => include_bytes!("../assets/hm03_head_grad_right.gif"),
        "hm03_sort_dn_on" => include_bytes!("../assets/hm03_sort_dn_on.gif"),
        "msn9_folder_yellow" => include_bytes!("../assets/msn9_folder_yellow.gif"),
        "msn9_folder_white" => include_bytes!("../assets/msn9_folder_white.gif"),
        "msn9_folder_msn" => include_bytes!("../assets/msn9_folder_msn.gif"),
        "msn9_folder_local" => include_bytes!("../assets/msn9_folder_local.gif"),
        "msn9_folder_collapse" => include_bytes!("../assets/msn9_folder_collapse.gif"),
        "msn9_message" => include_bytes!("../assets/msn9_message.gif"),
        "msn9_paperclip" => include_bytes!("../assets/msn9_paperclip.gif"),
        "msn9_important" => include_bytes!("../assets/msn9_important.gif"),
        "msn9_unread" => include_bytes!("../assets/msn9_unread.gif"),
        "msn9_read" => include_bytes!("../assets/msn9_read.gif"),
        "msn9_new" => include_bytes!("../assets/msn9_new.gif"),
        "msn9_delete" => include_bytes!("../assets/msn9_delete.gif"),
        "msn9_junk" => include_bytes!("../assets/msn9_junk.gif"),
        "msn9_listhead" => include_bytes!("../assets/msn9_listhead.gif"),
        "msn_search03_logo" => include_bytes!("../assets/msn_search03_logo.gif"),
        "msn_search03_fin" => include_bytes!("../assets/msn_search03_fin.gif"),
        "msn_search03_end" => include_bytes!("../assets/msn_search03_end.gif"),
        "msn_search03_glass" => include_bytes!("../assets/msn_search03_glass.gif"),
        "msn_search03_msn" => include_bytes!("../assets/msn_search03_msn.gif"),
        "msn_2003_logo" => include_bytes!("../assets/msn_2003_logo.gif"),
        "msn_2003_signin" => include_bytes!("../assets/msn_2003_signin.gif"),
        "msn2003_banner" => include_bytes!("../assets/msn2003_banner.gif"),
        "msn2003_topad" => include_bytes!("../assets/msn2003_topad.gif"),
        "msn2003_hs1" => include_bytes!("../assets/msn2003_hs1.gif"),
        "msn2003_hs2" => include_bytes!("../assets/msn2003_hs2.gif"),
        "msn2003_tab-back_line" => include_bytes!("../assets/msn2003_tab-back_line.gif"),
        "msn2003_tab-back_line_tall" => include_bytes!("../assets/msn2003_tab-back_line_tall.gif"),
        "msn2003_tab-bg_line_off" => include_bytes!("../assets/msn2003_tab-bg_line_off.gif"),
        "msn2003_tab-bg_line_on" => include_bytes!("../assets/msn2003_tab-bg_line_on.gif"),
        "msn2003_tab-end_off" => include_bytes!("../assets/msn2003_tab-end_off.gif"),
        "msn2003_tab-front_on" => include_bytes!("../assets/msn2003_tab-front_on.gif"),
        "msn2003_tab-mid_on2" => include_bytes!("../assets/msn2003_tab-mid_on2.gif"),
        "msn_2000_ad" => include_bytes!("../assets/msn_2000_ad.gif"),
        "msn_corner" => include_bytes!("../assets/msn_corner.gif"),
        "msn_chevrons" => include_bytes!("../assets/msn_chevrons.gif"),
        "msn_passport_signin" => include_bytes!("../assets/msn_passport_signin.gif"),
        "msn_search_2000" => include_bytes!("../assets/msn_search_2000.gif"),
        "msn_2000_logo" => include_bytes!("../assets/msn_2000_logo.gif"),
        "hotmail_logo" => include_bytes!("../assets/hotmail_logo.gif"),
        "hotmail_bg" => include_bytes!("../assets/hotmail_bg.gif"),
        "hotmail_passport" => include_bytes!("../assets/hotmail_passport.gif"),
        "aol99_news" => include_bytes!("../assets/aol-archive/99_hpmynewssm.gif"),
        "aol99_new" => include_bytes!("../assets/aol-archive/99_hpnew.gif"),
        "aol99_mailbox" => include_bytes!("../assets/aol-archive/99_nmmailbox.gif"),
        "aol04_signon" => include_bytes!("../assets/aol-archive/04_aol_mn_log_tx1.gif"),
        "aol99_mailwordmark" => include_bytes!("../assets/aol-archive/99_mailwordmark.gif"),
        "aol99_mailwrite" => include_bytes!("../assets/aol-archive/99_mailwrite.gif"),
        "aol99_mailexit" => include_bytes!("../assets/aol-archive/99_mailexit.gif"),
        "aol04_nav" => include_bytes!("../assets/aol-archive/04_aol_nv_mn_on.gif"),
        "aol99_logo" => include_bytes!("../assets/aol-archive/99_mega_aol_banner.gif"),
        "aol99_webcenters" => include_bytes!("../assets/aol-archive/99_hpwebcenticonsm.gif"),
        "aol04_aol_nv_wt_on" => include_bytes!("../assets/aol-archive/04_aol_nv_wt_on.gif"),
        "aol04_aol_nv_wy_on" => include_bytes!("../assets/aol-archive/04_aol_nv_wy_on.gif"),
        "aol04_aol_nv_hw_on" => include_bytes!("../assets/aol-archive/04_aol_nv_hw_on.gif"),
        "aol04_aol_wht_tx1" => include_bytes!("../assets/aol-archive/04_aol_wht_tx1.gif"),
        "aol04_aol_why_tx1" => include_bytes!("../assets/aol-archive/04_aol_why_tx1.gif"),
        "aol04_aol_pr_mn_tx1" => include_bytes!("../assets/aol-archive/04_aol_pr_mn_tx1.gif"),
        "aol04_aol_hp_mn_tx1" => include_bytes!("../assets/aol-archive/04_aol_hp_mn_tx1.gif"),
        "aol04_aol_dl_tx1" => include_bytes!("../assets/aol-archive/04_aol_dl_tx1.gif"),
        "aol04_logo" => include_bytes!("../assets/aol-archive/04_aol_gl_logo.gif"),
        "aol04_band" => include_bytes!("../assets/aol-archive/04_aol_mn_pr_ms_bg.gif"),
        "aol04_help" => include_bytes!("../assets/aol-archive/04_need_help.gif"),
        "aol03_search" => include_bytes!("../assets/aol-archive/03_search_brand_81x44.gif"),
        "aol_logo" => include_bytes!("../assets/aol_logo.gif"),
        "aol_mail_icon" => include_bytes!("../assets/aol_mail_icon.gif"),
        "aol_runman" => include_bytes!("../assets/aol_runman.gif"),
        "aol_signin" => include_bytes!("../assets/aol_signin.gif"),
        "prodigy_logo" => include_bytes!("../assets/prodigy_logo.gif"),
        "mindspring_logo" => include_bytes!("../assets/mindspring_logo.gif"),
        "mindspring_conn" => include_bytes!("../assets/mindspring_conn.gif"),
        "mindspring_today" => include_bytes!("../assets/mindspring_today.gif"),
        "mindspring_hotnews" => include_bytes!("../assets/mindspring_hotnews.gif"),
        _ => return None,
    };
    Some(bytes.to_vec())
}

/// Render crisp programmatic or embedded 1990s portal wordmark banners as `image/gif`.
pub fn render_portal_logo_gif(brand: &str) -> Vec<u8> {
    match brand.to_ascii_lowercase().as_str() {
        "hotmail" => return include_bytes!("../assets/hotmail_logo.gif").to_vec(),
        "aol" => return include_bytes!("../assets/aol_logo.gif").to_vec(),
        "prodigy" => return include_bytes!("../assets/prodigy_logo.gif").to_vec(),
        "mindspring" => return include_bytes!("../assets/mindspring_logo.gif").to_vec(),
        "yahoo" => {
            let w = 224u32;
            let h = 48u32;
            let mut img = RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 255]));
            let mut x = 22u32;
            for (i, ch) in "YAHOO!".chars().enumerate() {
                let y = if i % 2 == 0 { 8 } else { 11 };
                draw_scaled_glyph(&mut img, x + 2, y + 2, ch, 4, Rgba([120, 0, 0, 255]));
                draw_scaled_glyph(&mut img, x, y, ch, 4, Rgba([220, 16, 24, 255]));
                x += 30;
            }
            encode_rgba_gif(&img)
        }
        "msn" => {
            // 1998 MSN.com navy header emblem + 4-color butterfly tiles
            let w = 186u32;
            let h = 40u32;
            let mut img = RgbaImage::from_pixel(w, h, Rgba([0, 51, 153, 255]));
            // 4-color butterfly/window squares
            fill_rect(&mut img, 8, 6, 12, 12, Rgba([242, 80, 34, 255]));
            fill_rect(&mut img, 22, 6, 12, 12, Rgba([127, 186, 0, 255]));
            fill_rect(&mut img, 8, 20, 12, 12, Rgba([0, 164, 239, 255]));
            fill_rect(&mut img, 22, 20, 12, 12, Rgba([255, 185, 0, 255]));
            draw_scaled_text(&mut img, 44, 9, "MSN", 3, Rgba([255, 255, 255, 255]));
            draw_scaled_text(&mut img, 108, 16, ".COM", 2, Rgba([255, 215, 64, 255]));
            encode_rgba_gif(&img)
        }
        _ => {
            // Generic retro wordmark fallback banner
            let w = 256u32;
            let h = 44u32;
            let mut img = RgbaImage::from_pixel(w, h, Rgba([20, 8, 36, 255]));
            // Red planet horizon arc + stars
            for (sx, sy) in [(12, 8), (48, 6), (95, 36), (180, 7), (238, 12), (212, 35)] {
                img.put_pixel(sx, sy, Rgba([255, 255, 200, 255]));
            }
            fill_rect(&mut img, 6, 36, w - 12, 3, Rgba([196, 28, 48, 255]));
            draw_scaled_text(&mut img, 16, 11, "MINDSCAPE", 3, Rgba([255, 220, 110, 255]));
            encode_rgba_gif(&img)
        }
    }
}

/// Render an authentic 1996 7-segment glowing green LED odometer hit counter as `image/gif`.
pub fn render_led_counter_gif(value: u64) -> Vec<u8> {
    let digits_str = format!("{:06}", value % 1_000_000);
    let digit_w = 13u32;
    let pad = 4u32;
    let width = pad * 2 + digit_w * 6;
    let height = 22u32;

    let mut img = RgbaImage::from_pixel(width, height, Rgba([8, 12, 8, 255]));

    for x in 0..width {
        img.put_pixel(x, 0, Rgba([96, 96, 96, 255]));
        img.put_pixel(x, height - 1, Rgba([220, 220, 220, 255]));
    }
    for y in 0..height {
        img.put_pixel(0, y, Rgba([96, 96, 96, 255]));
        img.put_pixel(width - 1, y, Rgba([220, 220, 220, 255]));
    }

    const SEGMENTS: [u8; 10] = [
        0b111_0111, 0b001_0010, 0b101_1101, 0b101_1011, 0b011_1010, 0b110_1011, 0b110_1111,
        0b101_0010, 0b111_1111, 0b111_1011,
    ];

    let on_col = Rgba([0, 255, 72, 255]);
    let dim_col = Rgba([16, 46, 20, 255]);

    for (idx, ch) in digits_str.chars().enumerate() {
        let d = ch.to_digit(10).unwrap_or(0) as usize;
        let mask = SEGMENTS[d];
        let ox = pad + (idx as u32) * digit_w + 1;
        let oy = 3u32;

        draw_hline(
            &mut img,
            ox + 1,
            oy,
            7,
            if mask & 0b100_0000 != 0 {
                on_col
            } else {
                dim_col
            },
        );
        draw_hline(
            &mut img,
            ox + 1,
            oy + 7,
            7,
            if mask & 0b000_1000 != 0 {
                on_col
            } else {
                dim_col
            },
        );
        draw_hline(
            &mut img,
            ox + 1,
            oy + 14,
            7,
            if mask & 0b000_0001 != 0 {
                on_col
            } else {
                dim_col
            },
        );

        draw_vline(
            &mut img,
            ox,
            oy + 1,
            6,
            if mask & 0b010_0000 != 0 {
                on_col
            } else {
                dim_col
            },
        );
        draw_vline(
            &mut img,
            ox + 8,
            oy + 1,
            6,
            if mask & 0b001_0000 != 0 {
                on_col
            } else {
                dim_col
            },
        );
        draw_vline(
            &mut img,
            ox,
            oy + 8,
            6,
            if mask & 0b000_0100 != 0 {
                on_col
            } else {
                dim_col
            },
        );
        draw_vline(
            &mut img,
            ox + 8,
            oy + 8,
            6,
            if mask & 0b000_0010 != 0 {
                on_col
            } else {
                dim_col
            },
        );
    }

    encode_rgba_gif(&img)
}

/// Render a classic `88x31` 1990s beveled button badge as `image/gif`.
pub fn render_badge_88x31_gif(kind: &str) -> Vec<u8> {
    let (top, bot, bg, bar) = match kind {
        "netscape" => ("NETSCAPE", "NOW! 3.0", [0, 56, 107], [0, 128, 192]),
        "ape" => ("RUST APE", "PORTABLE", [72, 24, 96], [168, 85, 247]),
        "html32" => ("HTML 3.2", "CERTIFIED", [120, 64, 0], [217, 119, 6]),
        "rss" => ("RSS WIRE", "LIVE '98", [128, 24, 24], [220, 60, 60]),
        _ => ("RETROWEB", "PROXY 98", [0, 0, 128], [0, 128, 128]),
    };

    let w = 88u32;
    let h = 31u32;
    let mut img = RgbaImage::from_pixel(w, h, Rgba([bg[0], bg[1], bg[2], 255]));

    for y in 2..h - 2 {
        for x in 2..8 {
            img.put_pixel(x, y, Rgba([bar[0], bar[1], bar[2], 255]));
        }
    }

    for x in 0..w {
        img.put_pixel(x, 0, Rgba([255, 255, 255, 255]));
        img.put_pixel(x, 1, Rgba([212, 208, 200, 255]));
        img.put_pixel(x, h - 2, Rgba([96, 96, 96, 255]));
        img.put_pixel(x, h - 1, Rgba([16, 16, 16, 255]));
    }
    for y in 0..h {
        img.put_pixel(0, y, Rgba([255, 255, 255, 255]));
        img.put_pixel(1, y, Rgba([212, 208, 200, 255]));
        img.put_pixel(w - 2, y, Rgba([96, 96, 96, 255]));
        img.put_pixel(w - 1, y, Rgba([16, 16, 16, 255]));
    }

    draw_bitmap_text(&mut img, 12, 6, top, Rgba([255, 255, 255, 255]));
    draw_bitmap_text(&mut img, 12, 18, bot, Rgba([255, 230, 90, 255]));

    encode_rgba_gif(&img)
}

pub fn render_icon_16x16_gif(kind: &str) -> Vec<u8> {
    let mut img = RgbaImage::from_pixel(16, 16, Rgba([255, 255, 255, 0]));
    match kind {
        "folder" => {
            for x in 2..8 {
                img.put_pixel(x, 3, Rgba([180, 140, 20, 255]));
                img.put_pixel(x, 4, Rgba([255, 215, 70, 255]));
            }
            for y in 5..14 {
                for x in 1..15 {
                    let border = x == 1 || x == 14 || y == 5 || y == 13;
                    img.put_pixel(
                        x,
                        y,
                        if border {
                            Rgba([120, 90, 10, 255])
                        } else {
                            Rgba([255, 215, 70, 255])
                        },
                    );
                }
            }
        }
        "sun" => {
            for y in 0..16i32 {
                for x in 0..16i32 {
                    let dx = x - 8;
                    let dy = y - 8;
                    let d2 = dx * dx + dy * dy;
                    if d2 <= 20 {
                        img.put_pixel(x as u32, y as u32, Rgba([255, 200, 0, 255]));
                    } else if d2 <= 38 && (dx == 0 || dy == 0 || dx.abs() == dy.abs()) {
                        img.put_pixel(x as u32, y as u32, Rgba([245, 158, 11, 255]));
                    }
                }
            }
        }
        "rain" | "cloud" => {
            for y in 4..11 {
                for x in 2..14 {
                    img.put_pixel(x, y, Rgba([148, 163, 184, 255]));
                }
            }
            if kind == "rain" {
                for x in [4u32, 8, 12] {
                    img.put_pixel(x, 12, Rgba([37, 99, 235, 255]));
                    img.put_pixel(x - 1, 14, Rgba([37, 99, 235, 255]));
                }
            }
        }
        "mail" | "mail_unread" | "mail_read" => {
            let fill = if kind == "mail_read" {
                Rgba([235, 235, 235, 255])
            } else {
                Rgba([255, 240, 140, 255])
            };
            for y in 4..13 {
                for x in 1..15 {
                    let border = x == 1 || x == 14 || y == 4 || y == 12;
                    img.put_pixel(
                        x,
                        y,
                        if border {
                            Rgba([30, 50, 110, 255])
                        } else {
                            fill
                        },
                    );
                }
            }
            for i in 0..6u32 {
                img.put_pixel(2 + i, 5 + i, Rgba([180, 30, 30, 255]));
                img.put_pixel(13 - i, 5 + i, Rgba([180, 30, 30, 255]));
            }
        }
        _ => {
            for y in 2..15 {
                for x in 3..13 {
                    let border = x == 3 || x == 12 || y == 2 || y == 14;
                    img.put_pixel(
                        x,
                        y,
                        if border {
                            Rgba([64, 64, 96, 255])
                        } else {
                            Rgba([245, 245, 255, 255])
                        },
                    );
                }
            }
            for y in [5u32, 8, 11] {
                draw_hline(&mut img, 5, y, 6, Rgba([0, 0, 128, 255]));
            }
        }
    }
    encode_rgba_gif(&img)
}

fn encode_rgba_gif(img: &RgbaImage) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    if GifEncoder::new(&mut cursor)
        .encode(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgba8,
        )
        .is_ok()
    {
        cursor.into_inner()
    } else {
        Vec::new()
    }
}

fn fill_rect(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, col: Rgba<u8>) {
    for py in y..(y + h).min(img.height()) {
        for px in x..(x + w).min(img.width()) {
            img.put_pixel(px, py, col);
        }
    }
}

fn draw_hline(img: &mut RgbaImage, x: u32, y: u32, len: u32, col: Rgba<u8>) {
    for i in 0..len {
        if x + i < img.width() && y < img.height() {
            img.put_pixel(x + i, y, col);
            if y + 1 < img.height() {
                img.put_pixel(x + i, y + 1, col);
            }
        }
    }
}

fn draw_vline(img: &mut RgbaImage, x: u32, y: u32, len: u32, col: Rgba<u8>) {
    for i in 0..len {
        if x < img.width() && y + i < img.height() {
            img.put_pixel(x, y + i, col);
            if x + 1 < img.width() {
                img.put_pixel(x + 1, y + i, col);
            }
        }
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        '0' => [
            0b01110, 0b10011, 0b10101, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b10001, 0b01110,
        ],
        '\'' => [
            0b00100, 0b00100, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000,
        ],
        '.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100,
        ],
        '!' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        _ => [0; 7],
    }
}

fn draw_bitmap_text(img: &mut RgbaImage, mut x: u32, y: u32, text: &str, col: Rgba<u8>) {
    for ch in text.chars() {
        draw_scaled_glyph(img, x, y, ch, 1, col);
        x += 6;
    }
}

fn draw_scaled_text(
    img: &mut RgbaImage,
    mut x: u32,
    y: u32,
    text: &str,
    scale: u32,
    col: Rgba<u8>,
) {
    for ch in text.chars() {
        draw_scaled_glyph(img, x, y, ch, scale, col);
        x += 6 * scale;
    }
}

fn draw_scaled_glyph(img: &mut RgbaImage, x: u32, y: u32, ch: char, scale: u32, col: Rgba<u8>) {
    let rows = glyph_5x7(ch);
    for (ry, bits) in rows.iter().enumerate() {
        for rx in 0..5u32 {
            if (bits >> (4 - rx)) & 1 == 1 {
                fill_rect(
                    img,
                    x + rx * scale,
                    y + (ry as u32) * scale,
                    scale,
                    scale,
                    col,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_portal_logos_and_badges_are_valid_gifs() {
        for b in [
            "yahoo",
            "msn",
            "prodigy",
            "aol",
            "mindspring",
            "hotmail",
        ] {
            let gif = render_portal_logo_gif(b);
            assert!(gif.starts_with(b"GIF89a") || gif.starts_with(b"GIF87a"));
        }
        let counter = render_led_counter_gif(42098);
        assert!(counter.starts_with(b"GIF89a") || counter.starts_with(b"GIF87a"));
    }
}
