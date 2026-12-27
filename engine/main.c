/* SPDX-License-Identifier: MIT-0 OR 0BSD
 * Nintendo 3DS platform layer (libctru, citro2d, ndsp). */
#include <3ds.h>
#include <citro2d.h>
#include <malloc.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "core.h"

/* ---------- textures, loaded when first needed ---------- */
typedef struct { C3D_Tex tex; Tex3DS_SubTexture sub; bool loaded; } Tex;
static Tex *textures;
static bool purge, book_mode;
static bool reduce_flashes = true; /* safe choice by default */

static int pow2(int v) { int r = 8; while (r < v) r <<= 1; return r; }

static bool load_tex(int id) {
    const Graphic *g = &graphics[id];
    Tex *t = &textures[id];
    int tw = pow2(g->pw), th = pow2(g->ph);
    if (!C3D_TexInit(&t->tex, tw, th, GPU_RGBA8)) return false;
    C3D_TexSetFilter(&t->tex, GPU_LINEAR, GPU_LINEAR);
    u8 *dst = t->tex.data;
    memset(dst, 0, t->tex.size);
    for (int y = 0; y < g->ph; y++)
        for (int x = 0; x < g->pw; x++) {
            u32 morton = (x & 1) | ((y & 1) << 1) | ((x & 2) << 1) | ((y & 2) << 2) | ((x & 4) << 2) | ((y & 4) << 3);
            u32 o = ((((y >> 3) * (tw >> 3) + (x >> 3)) << 6) + morton) * 4;
            const u8 *s = g->rgba + (y * g->pw + x) * 4;
            dst[o] = s[3]; dst[o + 1] = s[2]; dst[o + 2] = s[1]; dst[o + 3] = s[0];
        }
    C3D_TexFlush(&t->tex);
    t->sub = (Tex3DS_SubTexture){g->pw, g->ph, 0.0f, 1.0f, (float)g->pw / tw, 1.0f - (float)g->ph / th};
    t->loaded = true;
    return true;
}

void gfx_frame_changed(void) { purge = true; }

static void purge_textures(void) {
    for (int i = 0; i < n_graphics; i++)
        if (textures[i].loaded) { C3D_TexDelete(&textures[i].tex); textures[i].loaded = false; }
    purge = false;
}

/* view = stage (300x400) to top screen */
static void view_matrix(float v[6]) {
    if (book_mode) { /* console turned 90 degrees clockwise: 240x320 picture */
        float m[6] = {0, -0.8f, 0.8f, 0, 40 + shake_y * 0.8f, 240 - shake_x * 0.8f};
        memcpy(v, m, sizeof m);
    } else {
        float m[6] = {0.6f, 0, 0, 0.6f, 110 + shake_x * 0.6f, shake_y * 0.6f};
        memcpy(v, m, sizeof m);
    }
}

static void set_view(const float a[6], const float b[6]) {
    C3D_Mtx m;
    Mtx_Identity(&m);
    m.r[0].x = a[0] * b[0] + a[2] * b[1];
    m.r[1].x = a[1] * b[0] + a[3] * b[1];
    m.r[0].y = a[0] * b[2] + a[2] * b[3];
    m.r[1].y = a[1] * b[2] + a[3] * b[3];
    m.r[0].w = a[0] * b[4] + a[2] * b[5] + a[4];
    m.r[1].w = a[1] * b[4] + a[3] * b[5] + a[5];
    C2D_ViewRestore(&m);
}

void gfx_draw(int id, const float m[6], float alpha) {
    if (!textures[id].loaded && !load_tex(id)) return;
    float v[6];
    view_matrix(v);
    set_view(v, m);
    const Graphic *g = &graphics[id];
    C2D_Image img = {&textures[id].tex, &textures[id].sub};
    C2D_ImageTint tint;
    C2D_AlphaImageTint(&tint, alpha);
    C2D_DrawImageAt(img, g->x, g->y, 0.5f, &tint, g->w / g->pw, g->h / g->ph);
}

/* ---------- sound ----------
 * ndsp is used when the DSP firmware is available. Otherwise csnd is used:
 * it needs no firmware file, so a console without dspfirm.cdc still has sound. */
#define CHANNELS 8
enum { AUDIO_NONE, AUDIO_NDSP, AUDIO_CSND };
static int audio = AUDIO_NONE;
static ndspWaveBuf waves[CHANNELS];
static int16_t **pcm;
static int *frames_in; /* samples per channel of pcm[i] */
static int csnd_ch[CHANNELS];
static int next_loop, next_sfx;

static void audio_start(void) {
    if (R_SUCCEEDED(ndspInit())) {
        audio = AUDIO_NDSP;
    } else if (R_SUCCEEDED(csndInit())) {
        int found = 0;
        for (int i = 0; i < 32 && found < CHANNELS; i++)
            if (csndChannels & BIT(i)) csnd_ch[found++] = i;
        if (found == CHANNELS) audio = AUDIO_CSND;
        else csndExit();
    }
    if (audio == AUDIO_NONE) return;
    pcm = calloc(n_sounds, sizeof *pcm);
    frames_in = calloc(n_sounds, sizeof *frames_in);
    for (int i = 0; i < n_sounds; i++) {
        /* csnd plays mono only here: stereo sounds are mixed down. */
        int step = audio == AUDIO_CSND ? sounds[i].channels : 1;
        int count = sounds[i].samples / step;
        pcm[i] = linearAlloc((size_t)count * 2);
        if (!pcm[i]) continue;
        const u8 *src = (const u8 *)sounds[i].pcm; /* may be unaligned */
        for (int k = 0; k < count; k++) {
            int sum = 0;
            for (int c = 0; c < step; c++) {
                int16_t v;
                memcpy(&v, src + (size_t)(k * step + c) * 2, 2);
                sum += v;
            }
            pcm[i][k] = (int16_t)(sum / step);
        }
        frames_in[i] = audio == AUDIO_CSND ? count : count / sounds[i].channels;
        if (audio == AUDIO_NDSP) DSP_FlushDataCache(pcm[i], (size_t)count * 2);
        else GSPGPU_FlushDataCache(pcm[i], (size_t)count * 2);
    }
}

void snd_play(int s, bool loop) {
    if (audio == AUDIO_NONE || s < 0 || s >= n_sounds || !pcm[s]) return;
    int ch = loop ? next_loop++ % 4 : 4 + next_sfx++ % 4;
    if (audio == AUDIO_CSND) {
        u32 flags = SOUND_FORMAT_16BIT | (loop ? SOUND_REPEAT : SOUND_ONE_SHOT);
        csndPlaySound(csnd_ch[ch], flags, sounds[s].rate, 1.0f, 0.0f, pcm[s], pcm[s], frames_in[s] * 2);
        csndExecCmds(false);
        return;
    }
    ndspChnReset(ch);
    ndspChnSetInterp(ch, NDSP_INTERP_LINEAR);
    ndspChnSetRate(ch, sounds[s].rate);
    ndspChnSetFormat(ch, sounds[s].channels == 2 ? NDSP_FORMAT_STEREO_PCM16 : NDSP_FORMAT_MONO_PCM16);
    memset(&waves[ch], 0, sizeof waves[ch]);
    waves[ch].data_vaddr = pcm[s];
    waves[ch].nsamples = frames_in[s];
    waves[ch].looping = loop;
    ndspChnWaveBufAdd(ch, &waves[ch]);
}

void snd_stop_all(void) {
    if (audio == AUDIO_NDSP)
        for (int ch = 0; ch < CHANNELS; ch++) ndspChnReset(ch);
    if (audio == AUDIO_CSND) {
        for (int ch = 0; ch < CHANNELS; ch++) CSND_SetPlayState(csnd_ch[ch], 0);
        csndExecCmds(false);
    }
}

static void audio_stop(void) {
    snd_stop_all();
    if (audio == AUDIO_NDSP) ndspExit();
    if (audio == AUDIO_CSND) csndExit();
}

static const char *audio_name(void) {
    return audio == AUDIO_NDSP ? "Sound: ON (DSP)" : audio == AUDIO_CSND ? "Sound: ON (CSND)" : "Sound: NOT AVAILABLE";
}

/* ---------- text ---------- */
static C2D_TextBuf textbuf;

static void text(float x, float y, float scale, u32 color, float width, const char *s) {
    C2D_Text t;
    C2D_TextParse(&t, textbuf, s);
    C2D_TextOptimize(&t);
    C2D_DrawText(&t, C2D_WithColor | C2D_WordWrap, x, y, 0.5f, scale, scale, color, width);
}

#define BTN_X 16
#define BTN_Y 118
#define BTN_W 288
#define BTN_H 64

/* Shown at EVERY start. */
static void draw_warning(C3D_RenderTarget *top, C3D_RenderTarget *bot, bool ready) {
    u32 white = C2D_Color32(255, 255, 255, 255), red = C2D_Color32(255, 40, 40, 255), grey = C2D_Color32(180, 180, 180, 255);
    C2D_TargetClear(top, C2D_Color32(0, 0, 0, 255));
    C2D_SceneBegin(top);
    C2D_ViewReset();
    text(160, 4, 0.8f, red, 390, "WARNING");
    text(8, 34, 0.48f, white, 384,
         "This game was NOT created by Stormwindsky. Covetous was created by Austin Breed.");
    text(8, 68, 0.48f, red, 384,
         "NOT FOR THE GENERAL PUBLIC. NOT FOR CHILDREN. It contains vulgar words and disturbing imagery.");
    text(8, 114, 0.48f, white, 384,
         "It can be dangerous for some people: flashing colors, sudden changes and screen shaking "
         "(risk of epileptic seizures). Stop playing and see a doctor if you feel unwell.");
    text(8, 178, 0.48f, white, 384,
         "All rights to the game belong to Austin Breed. This is an UNOFFICIAL 3DS port, made by Stormwindsky.");

    C2D_TargetClear(bot, C2D_Color32(0, 0, 0, 255));
    C2D_SceneBegin(bot);
    text(8, 4, 0.42f, white, 304,
         "The game and its source code are NOT free or open source. Only the homebrew engine that runs it "
         "on 3DS is licensed under MIT-0 and 0BSD.");
    text(8, 46, 0.4f, grey, 304,
         "HOME menu icon and banner sound only: CC0 1.0 (not made by Stormwindsky).\n"
         "Skull: AntumDeluge, original by Angry Amish.\n"
         "\"I see you\": Vinrax, slowed down by Stormwindsky.");
    C2D_DrawRectSolid(BTN_X, BTN_Y, 0.4f, BTN_W, BTN_H,
                      reduce_flashes ? C2D_Color32(0, 90, 40, 255) : C2D_Color32(120, 0, 0, 255));
    text(BTN_X + 8, BTN_Y + 5, 0.55f, white, BTN_W - 16,
         reduce_flashes ? "FLASHING: REDUCED" : "FLASHING: FULL (original)");
    text(BTN_X + 8, BTN_Y + 26, 0.4f, white, BTN_W - 16,
         "Touch to change. Reduced mode does not remove all risk.");
    if (ready) text(8, 196, 0.52f, red, 304, "A: I understand, play\nSTART: quit");
}

static void draw_game(C3D_RenderTarget *top, C3D_RenderTarget *bot) {
    u32 black = C2D_Color32(0, 0, 0, 255), grey = C2D_Color32(150, 150, 150, 255);
    float v[6], id[6] = {1, 0, 0, 1, 0, 0};
    C2D_TargetClear(top, black);
    C2D_SceneBegin(top);
    view_matrix(v);
    set_view(v, id);
    C2D_DrawRectSolid(0, 0, 0.5f, 300, 400, black);
    core_draw();
    C2D_ViewReset(); /* hide anything outside the original stage */
    float side = book_mode ? 40 : 110;
    C2D_DrawRectSolid(0, 0, 0.5f, side, 240, black);
    C2D_DrawRectSolid(400 - side, 0, 0.5f, side, 240, black);

    C2D_TargetClear(bot, black);
    C2D_SceneBegin(bot);
    C2D_ViewReset();
    text(8, 40, 0.5f, grey, 304, "D-Pad / Circle Pad: everything");
    text(8, 70, 0.5f, grey, 304, book_mode ? "SELECT: normal view" : "SELECT: big view (turn the console clockwise)");
    text(8, 116, 0.5f, grey, 304, core_ended() ? "THE END - START: play again" : "START: quit");
    text(8, 146, 0.5f, grey, 304, reduce_flashes ? "Flashing: reduced" : "Flashing: FULL");
    text(8, 170, 0.5f, grey, 304, audio_name());
    if (audio != AUDIO_NONE) text(170, 170, 0.5f, grey, 140, "Y: test sound");
    text(8, 200, 0.4f, grey, 304, "Covetous (c) Austin Breed. Unofficial port by Stormwindsky.");
}

static uint8_t *read_all(const char *path, size_t *size) {
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    rewind(f);
    uint8_t *d = malloc(n);
    if (d && fread(d, 1, n, f) != (size_t)n) { free(d); d = NULL; }
    fclose(f);
    *size = n;
    return d;
}

int main(void) {
    gfxInitDefault();
    romfsInit();
    C3D_Init(C3D_DEFAULT_CMDBUF_SIZE);
    C2D_Init(8192);
    C2D_Prepare();
    C3D_FrameRate(30); /* same speed as the original: 30 fps */
    C3D_RenderTarget *top = C2D_CreateScreenTarget(GFX_TOP, GFX_LEFT);
    C3D_RenderTarget *bot = C2D_CreateScreenTarget(GFX_BOTTOM, GFX_LEFT);
    textbuf = C2D_TextBufNew(4096);
    srand((unsigned)svcGetSystemTick());

    bool warning = true, loaded = false;
    uint8_t *data = NULL;
    int frames = 0;
    while (aptMainLoop()) {
        hidScanInput();
        u32 down = hidKeysDown(), held = hidKeysHeld();
        if (warning) {
            if (down & KEY_START) break;
            if (down & KEY_TOUCH) {
                touchPosition t;
                hidTouchRead(&t);
                if (t.px >= BTN_X && t.px < BTN_X + BTN_W && t.py >= BTN_Y && t.py < BTN_Y + BTN_H)
                    reduce_flashes = !reduce_flashes;
            }
            if ((down & KEY_A) && frames > 45) {
                size_t size = 0;
                data = read_all("romfs:/game.bin", &size);
                loaded = data && core_load(data, size);
                if (!loaded) break;
                textures = calloc(n_graphics, sizeof *textures);
                audio_start();
                core_set_safe(reduce_flashes);
                core_restart(); /* starts the title screen with sound ready */
                warning = false;
            }
        } else {
            if (down & KEY_SELECT) book_mode = !book_mode;
            if (down & KEY_Y)
                for (int i = 0; i < n_sounds; i++)
                    if (!strcmp(sounds[i].name, "eat")) snd_play(i, false);
            if (down & KEY_START) {
                if (core_ended()) core_restart();
                else break;
            }
            /* In big view the console is rotated, so the directions rotate too. */
            int k = 0;
            if (held & (book_mode ? KEY_UP : KEY_RIGHT)) k |= K_RIGHT;
            if (held & (book_mode ? KEY_DOWN : KEY_LEFT)) k |= K_LEFT;
            if (held & (book_mode ? KEY_LEFT : KEY_UP)) k |= K_UP;
            if (held & (book_mode ? KEY_RIGHT : KEY_DOWN)) k |= K_DOWN;
            core_tick(k);
        }
        C3D_FrameBegin(C3D_FRAME_SYNCDRAW);
        if (!warning && purge) purge_textures();
        C2D_TextBufClear(textbuf);
        if (warning) draw_warning(top, bot, frames > 45);
        else draw_game(top, bot);
        C3D_FrameEnd(0);
        frames++;
    }

    audio_stop();
    C2D_TextBufDelete(textbuf);
    C2D_Fini();
    C3D_Fini();
    romfsExit();
    gfxExit();
    return 0;
}
