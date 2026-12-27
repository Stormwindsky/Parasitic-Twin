/* SPDX-License-Identifier: MIT-0 OR 0BSD */
#ifndef CORE_H
#define CORE_H
#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>

enum { K_LEFT = 1, K_RIGHT = 2, K_UP = 4, K_DOWN = 8 };

typedef struct { float x, y, w, h; int pw, ph; const uint8_t *rgba; } Graphic;
typedef struct { char name[8]; int rate, channels, samples; const int16_t *pcm; } Sound;

extern Graphic *graphics;
extern Sound *sounds;
extern int n_graphics, n_sounds;
extern float shake_x, shake_y;

bool core_load(const uint8_t *data, size_t size);
void core_restart(void);
void core_tick(int keys);
void core_draw(void);
void core_set_safe(bool safe); /* reduced flashing and no screen shake */
int core_root_frame(void);      /* 0..25 */
bool core_ended(void);

/* provided by the platform */
void gfx_draw(int graphic, const float m[6], float alpha);
void gfx_frame_changed(void);
void snd_play(int sound, bool loop);
void snd_stop_all(void);
#endif
