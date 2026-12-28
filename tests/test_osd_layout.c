// SPDX-License-Identifier: GPL-2.0-only
/*
 * Host-side unit tests for shared OSD layout placement, card-list parsing,
 * and stats formatting helpers (no X11/Wayland display required).
 */

#include <assert.h>
#include <stdio.h>
#include <string.h>

#include "everlive_osd.h"

static void test_top_and_bottom_placement(void)
{
	struct everlive_osd_card card = { .width = 620, .height = 48 };
	struct everlive_osd_stats stats = { .width = 340, .height = 84 };
	SDL_Rect card_dest = { 0 };
	SDL_Rect stats_dest = { 0 };
	int win_w = 1920;
	int win_h = 1080;

	/* Top position: Quick Nav Bar centered, Stats Card Top-Right */
	everlive_osd_place_card(&card_dest, &card, false, 1.0f, win_w, win_h);
	everlive_osd_place_stats(&stats_dest, &stats, false, &card_dest, true,
				 1.0f, win_w, win_h);
	assert(card_dest.x == (win_w - card.width) / 2);
	assert(card_dest.y == 34);
	assert(stats_dest.x == win_w - 34 - stats.width);
	assert(stats_dest.y == 34);
	assert(card_dest.x + card_dest.w < stats_dest.x);

	/* Bottom position: Quick Nav Bar centered, Stats Card Bottom-Right */
	everlive_osd_place_card(&card_dest, &card, true, 1.0f, win_w, win_h);
	everlive_osd_place_stats(&stats_dest, &stats, true, &card_dest, true,
				 1.0f, win_w, win_h);
	assert(card_dest.x == (win_w - card.width) / 2);
	assert(card_dest.y == win_h - 34 - card.height);
	assert(stats_dest.x == win_w - 34 - stats.width);
	assert(stats_dest.y == win_h - 34 - stats.height);
	assert(card_dest.x + card_dest.w < stats_dest.x);

	/* Max width leaves room for centered card + right margin + gap */
	int max_w = everlive_osd_stats_max_width(win_w, card.width, 1.0f);
	assert(max_w >= 160 && max_w <= win_w / 2);
}

static void test_narrow_viewport_stats_stacking(void)
{
	struct everlive_osd_card card = { .width = 620, .height = 66 };
	struct everlive_osd_stats stats = { .width = 340, .height = 86 };
	SDL_Rect card_dest = { 0 };
	SDL_Rect stats_dest = { 0 };

	/* Narrow 900x1080: centered card + gap + stats > 900 - 8 -> stacks vertically */
	everlive_osd_place_card(&card_dest, &card, false, 1.0f, 900, 1080);
	everlive_osd_place_stats(&stats_dest, &stats, false, &card_dest, true,
				 1.0f, 900, 1080);
	assert(stats_dest.x == 900 - 34 - stats.width);
	assert(stats_dest.y == card_dest.y + card_dest.h + 10);

	everlive_osd_place_card(&card_dest, &card, true, 1.0f, 900, 1080);
	everlive_osd_place_stats(&stats_dest, &stats, true, &card_dest, true,
				 1.0f, 900, 1080);
	assert(stats_dest.x == 900 - 34 - stats.width);
	assert(stats_dest.y + stats_dest.h == card_dest.y - 10);

	/* Portrait 720x1280: stays inside [8, win - 8] */
	everlive_osd_place_card(&card_dest, &card, false, 1.0f, 720, 1280);
	everlive_osd_place_stats(&stats_dest, &stats, false, &card_dest, true,
				 1.0f, 720, 1280);
	assert(stats_dest.x >= 8 && stats_dest.x + stats_dest.w <= 720 - 8);
	assert(stats_dest.y == card_dest.y + card_dest.h + 10);
}

static void test_popup_direction(void)
{
	struct everlive_osd_popup popup = {
		.width = 240,
		.height = 128,
		.kind = EVERLIVE_OSD_POPUP_CARDS,
	};
	SDL_Rect card_top = { .x = (1920 - 620) / 2, .y = 34, .w = 620, .h = 48 };
	SDL_Rect card_bot = { .x = (1920 - 620) / 2, .y = 1080 - 34 - 48, .w = 620, .h = 48 };
	SDL_Rect anchor = { .x = 12, .y = 8, .w = 120, .h = 32 };
	SDL_Rect dst = { 0 };

	/* osd_position == top -> floating 6px below Quick Navigation Bar */
	everlive_osd_place_popup(&dst, &popup, &card_top, &anchor, false, 1.0f,
				 1920, 1080);
	assert(dst.x == card_top.x + anchor.x);
	assert(dst.y == card_top.y + card_top.h + 6);

	/* osd_position == bottom -> floating 6px above Quick Navigation Bar */
	everlive_osd_place_popup(&dst, &popup, &card_bot, &anchor, true, 1.0f,
				 1920, 1080);
	assert(dst.x == card_bot.x + anchor.x);
	assert(dst.y + dst.h == card_bot.y - 6);

	/* Aspect popup floats identically with 6px gap outside Quick Navigation Bar */
	popup.kind = EVERLIVE_OSD_POPUP_ASPECT;
	everlive_osd_place_popup(&dst, &popup, &card_top, &anchor, false, 1.0f,
				 1920, 1080);
	assert(dst.x == card_top.x + anchor.x);
	assert(dst.y == card_top.y + card_top.h + 6);

	everlive_osd_place_popup(&dst, &popup, &card_bot, &anchor, true, 1.0f,
				 1920, 1080);
	assert(dst.x == card_bot.x + anchor.x);
	assert(dst.y + dst.h == card_bot.y - 6);
}

static void test_parse_cards(void)
{
	struct everlive_osd_card_entry entries[EVERLIVE_OSD_MAX_CARDS];
	int n;

	n = everlive_osd_parse_cards(
		"0000:03:00.0|GC570D|Live Gamer DUO · 03:00.0|0000:03:00.0;"
		"|SKIP|Bad|00:00.0;"
		"0000:85:00.0|GC573|Live Gamer 4K · 85:00.0|0000:85:00.0",
		entries, EVERLIVE_OSD_MAX_CARDS);
	assert(n == 2);
	assert(strcmp(entries[0].id, "0000:03:00.0") == 0);
	assert(strcmp(entries[0].short_label, "GC570D") == 0);
	assert(strcmp(entries[0].bus, "0000:03:00.0") == 0);
	assert(strcmp(entries[1].id, "0000:85:00.0") == 0);
	assert(strcmp(entries[1].short_label, "GC573") == 0);

	/* Single-card spec parses cleanly */
	n = everlive_osd_parse_cards(
		"0000:03:00.0|GC570D|Live Gamer DUO · 03:00.0|0000:03:00.0",
		entries, EVERLIVE_OSD_MAX_CARDS);
	assert(n == 1);
	assert(strcmp(entries[0].id, "0000:03:00.0") == 0);
	assert(strcmp(entries[0].display_name, "Live Gamer DUO · 03:00.0") == 0);

	assert(everlive_osd_parse_cards("", entries, EVERLIVE_OSD_MAX_CARDS) == 0);
	assert(everlive_osd_parse_cards(NULL, entries, EVERLIVE_OSD_MAX_CARDS) == 0);
}

static void test_stats_formatting(void)
{
	char buf[256];

	/* Header: dual-input vs single-input */
	everlive_osd_format_stats_header(buf, sizeof(buf), "GC570D", 0);
	assert(strcmp(buf, "GC570D \xC2\xB7 HDMI 1") == 0);
	everlive_osd_format_stats_header(buf, sizeof(buf), "GC570D", 1);
	assert(strcmp(buf, "GC570D \xC2\xB7 HDMI 2") == 0);
	everlive_osd_format_stats_header(buf, sizeof(buf), "GC573", -1);
	assert(strcmp(buf, "GC573") == 0);

	/* Row 1: No Signal never repeats resolution */
	everlive_osd_format_stats_row1(buf, sizeof(buf), false, 1920, 1080,
				       1920, 1080, 60.0, NULL);
	assert(strcmp(buf, "No Signal") == 0);

	/* Row 1: 1:1 omits arrow */
	everlive_osd_format_stats_row1(buf, sizeof(buf), true, 1920, 1080,
				       1920, 1080, 60.0, NULL);
	assert(strcmp(buf, "1920\xC3\x97" "1080 @ 60 FPS") == 0);
	assert(strstr(buf, "\xE2\x86\x92") == NULL);

	/* Row 1: scaled shows SRCxH -> DSTxH */
	everlive_osd_format_stats_row1(buf, sizeof(buf), true, 3840, 2160,
				       1920, 1080, 59.94, NULL);
	assert(strcmp(buf, "3840\xC3\x97" "2160 \xE2\x86\x92 1920\xC3\x97"
			    "1080 @ 59.94 FPS") == 0);

	/* Row 2: No Signal omits pixel format, Muted shows Muted (never Vol Muted/100%) */
	everlive_osd_format_stats_row2(buf, sizeof(buf), false, "YUYV",
				       "Auto", false, 2, true, 100, NULL);
	assert(strstr(buf, "YUYV") == NULL);
	assert(strstr(buf, "Bilinear") != NULL);
	assert(strstr(buf, "Muted") != NULL);
	assert(strstr(buf, "Vol Muted") == NULL);

	/* Row 2: Live includes YUYV, Integer, Vol 80%, and clamps >100% to Vol 100% */
	everlive_osd_format_stats_row2(buf, sizeof(buf), true, "YUYV",
				       "16:9", true, 2, false, 80, NULL);
	assert(strstr(buf, "YUYV") != NULL);
	assert(strstr(buf, "Integer") != NULL);
	assert(strstr(buf, "Vol 80%") != NULL);

	static_assert(EVERLIVE_OSD_VOLUME_MAX == 100,
		      "OSD volume must be capped at 100%");
	everlive_osd_format_stats_row2(buf, sizeof(buf), true, "YUYV",
				       "Auto", false, 2, false, 150, NULL);
	assert(strstr(buf, "Vol 100%") != NULL);
}

int main(void)
{
	printf("=== Running OSD layout & formatting tests ===\n");
	test_top_and_bottom_placement();
	test_narrow_viewport_stats_stacking();
	test_popup_direction();
	test_parse_cards();
	test_stats_formatting();
	printf("=== All OSD layout & formatting tests passed! ===\n");
	return 0;
}
