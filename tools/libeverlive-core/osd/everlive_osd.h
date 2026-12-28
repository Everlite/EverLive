/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * Shared Console Hub OSD renderer.
 *
 * The engine owns the SDL window and the video renderer; this module owns the
 * presentation of the identity/control card.  It deliberately lives outside
 * libeverlive-core so the core library does not grow an SDL/TTF dependency.
 */

#ifndef EVERLIVE_OSD_H
#define EVERLIVE_OSD_H

#include <SDL.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "everlive_osd_theme.h"

#define EVERLIVE_OSD_MAX_CARDS	8
#define EVERLIVE_OSD_VOLUME_MAX	100

/* Font Awesome Free 6 solid codepoints. */
#define EVERLIVE_OSD_ICON_CHEVRON	0xF078
#define EVERLIVE_OSD_ICON_PIP		0xF2D2 /* window-restore / PiP */
#define EVERLIVE_OSD_ICON_VOLUME		0xF028
#define EVERLIVE_OSD_ICON_MUTE		0xF6A9
#define EVERLIVE_OSD_ICON_EXPAND		0xF065
#define EVERLIVE_OSD_ICON_COMPRESS	0xF066
#define EVERLIVE_OSD_ICON_ARROW_RIGHT	0xF061
#define EVERLIVE_OSD_ICON_RECORD		0xF111 /* solid circle */
#define EVERLIVE_OSD_ICON_STOP		0xF04D
#define EVERLIVE_OSD_ICON_DOT		0xF111
#define EVERLIVE_OSD_ICON_HIDE		0xF070 /* eye-slash */
#define EVERLIVE_OSD_ICON_CHART		0xF080 /* chart-bar */
#define EVERLIVE_OSD_ICON_XMARK		0xF00D
#define EVERLIVE_OSD_ICON_INPUT		0xF2F6 /* right-to-bracket */
#define EVERLIVE_OSD_ICON_TABLE_CELLS	0xF00A /* table-cells */
#define EVERLIVE_OSD_ICON_MAXIMIZE	0xF31E
#define EVERLIVE_OSD_ICON_MINIMIZE	0xF78C

enum everlive_osd_action {
	EVERLIVE_OSD_ACTION_NONE = 0,
	EVERLIVE_OSD_ACTION_CARD,
	EVERLIVE_OSD_ACTION_INPUT_1,
	EVERLIVE_OSD_ACTION_INPUT_2,
	EVERLIVE_OSD_ACTION_ASPECT,
	EVERLIVE_OSD_ACTION_SCALE,
	EVERLIVE_OSD_ACTION_PIP,
	EVERLIVE_OSD_ACTION_VOLUME,
	EVERLIVE_OSD_ACTION_MUTE,
	EVERLIVE_OSD_ACTION_FULLSCREEN,
	EVERLIVE_OSD_ACTION_RECORD,
	EVERLIVE_OSD_ACTION_STATS,
	EVERLIVE_OSD_ACTION_HIDE,
	EVERLIVE_OSD_ACTION_STATS_CLOSE,
	EVERLIVE_OSD_ACTION_INFO,
	EVERLIVE_OSD_ACTION_COUNT,
};

struct everlive_osd_card_entry {
	char id[64];
	char short_label[32];
	char display_name[96];
	char bus[32];
};

struct everlive_osd_snapshot {
	const char *title;
	const char *details;		/* identity hover pill */
	const struct everlive_osd_card_entry *cards;
	int card_count;
	int active_card_index;
	bool signal_live;
	bool show_input;
	int input_index;		/* 0/1 on DUO, -1 otherwise */
	int aspect_index;		/* auto/16:9/4:3/stretch */
	bool scale_integer;
	bool pip;
	bool muted;
	bool fullscreen;
	bool recording;
	bool stats_active;
	bool interactive;
	enum everlive_osd_action hover_action;
	int volume_pct;
};

struct everlive_osd_hitbox {
	SDL_Rect rect;
	enum everlive_osd_action action;
};

struct everlive_osd_stats {
	SDL_Texture *texture;
	int width;
	int height;
	float scale;
	int viewport_w;
	int viewport_h;
	unsigned generation;
	char cache_key[768];
	struct everlive_osd_hitbox hits[1];
	int hit_count;
	enum everlive_osd_action hover_action;
};

struct everlive_osd_card {
	SDL_Texture *texture;
	int width;
	int height;
	float scale;
	int viewport_w;
	int viewport_h;
	unsigned generation;
	char cache_key[768];
	SDL_Texture *tooltip;
	int tooltip_width;
	int tooltip_height;
	enum everlive_osd_action tooltip_action;
	float tooltip_scale;
	char tooltip_key[96];
	SDL_Texture *details;
	int details_width;
	int details_height;
	float details_scale;
	char details_text[192];
	char details_key[224];
	int input_index;
	int aspect_index;
	bool scale_integer;
	SDL_Rect volume_track;
	struct everlive_osd_hitbox hits[EVERLIVE_OSD_ACTION_COUNT];
	int hit_count;
};

enum everlive_osd_tone {
	EVERLIVE_OSD_TONE_NEUTRAL = 0,
	EVERLIVE_OSD_TONE_MINT,
	EVERLIVE_OSD_TONE_WARN,
	EVERLIVE_OSD_TONE_DANGER,
};

enum everlive_osd_popup_kind {
	EVERLIVE_OSD_POPUP_NONE = 0,
	EVERLIVE_OSD_POPUP_ASPECT,
	EVERLIVE_OSD_POPUP_VOLUME,
	EVERLIVE_OSD_POPUP_CARDS,
};

struct everlive_osd_popup {
	SDL_Texture *texture;
	int width;
	int height;
	enum everlive_osd_popup_kind kind;
	SDL_Rect aspect_rows[4];
	SDL_Rect volume_track;
	SDL_Rect volume_mute_rect;
	SDL_Rect card_rows[EVERLIVE_OSD_MAX_CARDS];
	int card_row_count;
};

int everlive_osd_init(void);
void everlive_osd_shutdown(void);
bool everlive_osd_available(void);
void everlive_osd_set_font_dir(const char *dir);

bool everlive_osd_build_card(SDL_Renderer *renderer,
			     const struct everlive_osd_snapshot *snap,
			     float scale, int viewport_w, int viewport_h,
			     struct everlive_osd_card *out);
bool everlive_osd_build_popup(SDL_Renderer *renderer,
			      enum everlive_osd_popup_kind kind,
			      int selected_input, int hover_input,
			      int volume_pct, bool muted,
			      const struct everlive_osd_card_entry *cards,
			      int card_count,
			      int min_width, bool above,
			      float scale, struct everlive_osd_popup *out);
bool everlive_osd_build_tooltip(SDL_Renderer *renderer,
				struct everlive_osd_card *card,
				enum everlive_osd_action action,
				float scale);
void everlive_osd_render_tooltip(SDL_Renderer *renderer,
				 const struct everlive_osd_card *card,
				 const SDL_Rect *anchor,
				 int viewport_w, int viewport_h);
bool everlive_osd_build_details(SDL_Renderer *renderer,
				struct everlive_osd_card *card,
				float scale);
void everlive_osd_render_details(SDL_Renderer *renderer,
				 const struct everlive_osd_card *card,
				 const SDL_Rect *anchor,
				 int viewport_w, int viewport_h);
bool everlive_osd_build_text(SDL_Renderer *renderer, const char *text,
			     int viewport_h, SDL_Texture **texture,
			     int *width, int *height, int *scale_out);
bool everlive_osd_build_toast(SDL_Renderer *renderer, const char *text,
			      enum everlive_osd_tone tone, int viewport_h,
			      SDL_Texture **texture, int *width, int *height,
			      int *scale_out);

int everlive_osd_parse_cards(const char *spec,
			     struct everlive_osd_card_entry *out,
			     int max_cards);
void everlive_osd_place_card(SDL_Rect *dst,
			     const struct everlive_osd_card *card,
			     bool bottom, float scale,
			     int win_w, int win_h);
void everlive_osd_place_popup(SDL_Rect *dst,
			      const struct everlive_osd_popup *popup,
			      const SDL_Rect *card_dest,
			      const SDL_Rect *anchor_local,
			      bool above, float scale,
			      int win_w, int win_h);
void everlive_osd_format_stats_header(char *buf, size_t size,
				      const char *card_name,
				      int input_index);
void everlive_osd_format_stats_row1(char *buf, size_t size,
				    bool signal_live,
				    unsigned int in_w, unsigned int in_h,
				    unsigned int out_w, unsigned int out_h,
				    double fps, const char *suffix);
void everlive_osd_format_stats_row2(char *buf, size_t size,
				    bool signal_live,
				    const char *pixfmt,
				    const char *aspect,
				    bool scale_integer,
				    unsigned int audio_ch,
				    bool muted, int volume_pct,
				    const char *extra);

int everlive_osd_stats_max_width(int viewport_w, int card_width,
				 float scale);
bool everlive_osd_build_stats(SDL_Renderer *renderer,
			      const char *title, bool signal_live,
			      const char *row1, const char *row2,
			      int max_width,
			      enum everlive_osd_action hover_action,
			      float scale, int viewport_w, int viewport_h,
			      struct everlive_osd_stats *out);
void everlive_osd_place_stats(SDL_Rect *dst,
			      const struct everlive_osd_stats *stats,
			      bool bottom, const SDL_Rect *card_dest,
			      bool card_visible, float scale,
			      int win_w, int win_h);
void everlive_osd_render_stats(SDL_Renderer *renderer,
			       const struct everlive_osd_stats *stats,
			       const SDL_Rect *dest, int win_w, int win_h);
const struct everlive_osd_hitbox *everlive_osd_stats_hit(
	const struct everlive_osd_stats *stats, int local_x, int local_y);
void everlive_osd_destroy_stats(struct everlive_osd_stats *stats);

void everlive_osd_destroy_card(struct everlive_osd_card *card);
void everlive_osd_destroy_popup(struct everlive_osd_popup *popup);

#endif /* EVERLIVE_OSD_H */
