/* SPDX-License-Identifier: MIT-0 OR 0BSD
 * Small native timeline engine for Covetous. No Flash player, no ActionScript. */
#include <stdlib.h>
#include <string.h>
#include "core.h"

enum { OP_STOP = 1, OP_ROOT_NEXT, OP_PLAY, OP_STOP_SOUNDS, OP_LOOP_SOUND, OP_SPEED, OP_FOOD_LIMIT,
       OP_FOOD_RESET, OP_MASH_RESET, OP_SHAKE, OP_SHAKE_OFF, OP_EXPIRE, OP_ROOT_DEAD, OP_FOOD_ADD };
enum { B_NONE, B_WALL, B_SLOW_WALL, B_PLAYER, B_FOOD, B_CROSS, B_ANYKEY, B_MASH, B_MASK };
#define DEAD_FRAME 23
#define BOSS_FRAME 19

typedef struct { uint32_t op; float arg; } Op;
typedef struct { uint32_t uid; int ref; bool is_clip; int behavior; float m[6], alpha; } Inst;
typedef struct { int n_ops, n_inst; Op *ops; Inst *inst; } Frame;
typedef struct { int n; Frame *f; } Clip;
typedef struct Node Node;
struct Node { Inst in; int frame, n; bool playing, removed; Node *child; };

Graphic *graphics;
Sound *sounds;
int n_graphics, n_sounds;
float shake_x, shake_y;

static Clip *clips;
static bool safe_mode = true;
static int n_clips, keys_held, food, food_limit, mash, pending = -1;
static float speed = 1, shake;
static Node root, *player, *boss;

static const uint8_t *p, *end;
static void rd(void *dst, size_t n) {
    if ((size_t)(end - p) < n) { memset(dst, 0, n); p = end; return; }
    memcpy(dst, p, n); p += n;
}
static uint32_t u32(void) { uint32_t v; rd(&v, 4); return v; }
static float f32(void) { float v; rd(&v, 4); return v; }
static const void *take(size_t n) {
    if ((size_t)(end - p) < n) { p = end; return NULL; }
    const void *r = p; p += n; return r;
}

bool core_load(const uint8_t *data, size_t size) {
    p = data; end = data + size;
    if (size < 20 || memcmp(data, "CVT1", 4)) return false;
    p += 8;
    n_graphics = u32(); n_sounds = u32(); n_clips = u32();
    graphics = calloc(n_graphics, sizeof *graphics);
    sounds = calloc(n_sounds, sizeof *sounds);
    clips = calloc(n_clips, sizeof *clips);
    if (!graphics || !sounds || !clips) return false;
    for (int i = 0; i < n_graphics; i++) {
        Graphic *g = &graphics[i]; uint16_t w, h;
        g->x = f32(); g->y = f32(); g->w = f32(); g->h = f32();
        rd(&w, 2); rd(&h, 2); g->pw = w; g->ph = h;
        g->rgba = take((size_t)w * h * 4);
        if (!g->rgba) return false;
    }
    for (int i = 0; i < n_sounds; i++) {
        Sound *s = &sounds[i];
        rd(s->name, 8); s->rate = u32(); s->channels = u32(); s->samples = u32();
        s->pcm = take((size_t)(s->samples + (s->samples & 1)) * 2);
        if (!s->pcm) return false;
    }
    for (int c = 0; c < n_clips; c++) {
        clips[c].n = u32();
        clips[c].f = calloc(clips[c].n, sizeof(Frame));
        for (int i = 0; i < clips[c].n; i++) {
            Frame *f = &clips[c].f[i];
            f->n_ops = u32(); f->ops = calloc(f->n_ops + 1, sizeof(Op));
            for (int k = 0; k < f->n_ops; k++) { f->ops[k].op = u32(); f->ops[k].arg = f32(); }
            f->n_inst = u32(); f->inst = calloc(f->n_inst + 1, sizeof(Inst));
            for (int k = 0; k < f->n_inst; k++) {
                Inst *in = &f->inst[k]; uint16_t ref; uint8_t b[2];
                in->uid = u32(); rd(&ref, 2); rd(b, 2);
                in->ref = ref; in->is_clip = b[0]; in->behavior = b[1];
                for (int j = 0; j < 6; j++) in->m[j] = f32();
                in->alpha = f32();
            }
        }
    }
    core_restart();
    return true;
}

static void free_node(Node *n) {
    for (int i = 0; i < n->n; i++) free_node(&n->child[i]);
    free(n->child); n->child = NULL; n->n = 0;
}

static void enter_frame(Node *n, int frame);

/* Updates the children of a clip, keeping the state of instances that stay. */
static void sync_children(Node *n) {
    const Frame *f = &clips[n->in.ref].f[n->frame];
    Node *next = calloc(f->n_inst + 1, sizeof(Node));
    bool *fresh = calloc(f->n_inst + 1, sizeof(bool));
    for (int i = 0; i < f->n_inst; i++) {
        int j = 0;
        while (j < n->n && !(n->child[j].in.uid == f->inst[i].uid && n->child[j].in.is_clip == f->inst[i].is_clip)) j++;
        if (j < n->n) {
            next[i] = n->child[j];
            n->child[j].child = NULL; n->child[j].n = 0;
            float x = next[i].in.m[4], y = next[i].in.m[5];
            next[i].in = f->inst[i];
            if (next[i].in.behavior == B_PLAYER) { next[i].in.m[4] = x; next[i].in.m[5] = y; }
        } else {
            next[i].in = f->inst[i];
            next[i].playing = true;
            fresh[i] = true;
        }
    }
    free_node(n);
    n->child = next; n->n = f->n_inst;
    for (int i = 0; i < n->n; i++)
        if (fresh[i] && n->child[i].in.is_clip && clips[n->child[i].in.ref].n) enter_frame(&n->child[i], 0);
    free(fresh);
}

static void run_ops(Node *n) {
    const Frame *f = &clips[n->in.ref].f[n->frame];
    for (int i = 0; i < f->n_ops; i++) {
        float a = f->ops[i].arg;
        switch (f->ops[i].op) {
        case OP_STOP: n->playing = false; break;
        case OP_PLAY: if (n != &root) n->playing = true; break;
        case OP_ROOT_NEXT: pending = root.frame + 1; break;
        case OP_ROOT_DEAD: pending = DEAD_FRAME; break;
        case OP_STOP_SOUNDS: snd_stop_all(); break;
        case OP_LOOP_SOUND: snd_play((int)a, true); break;
        case OP_SPEED: speed = a; break;
        case OP_FOOD_LIMIT: food_limit = (int)a; break;
        case OP_FOOD_RESET: food = 0; break;
        case OP_FOOD_ADD: if (++food == food_limit) pending = root.frame + 1; break;
        case OP_MASH_RESET: mash = 0; break;
        case OP_SHAKE: shake = a; break;
        case OP_SHAKE_OFF: shake = 0; shake_x = shake_y = 0; break;
        case OP_EXPIRE: n->removed = true; break;
        }
    }
}

static void enter_frame(Node *n, int frame) {
    n->frame = frame;
    sync_children(n);
    run_ops(n);
}

static void advance(Node *n) {
    if (n->removed || !n->in.is_clip) return;
    int count = clips[n->in.ref].n;
    if (n != &root && n->playing && count > 1) enter_frame(n, (n->frame + 1) % count);
    for (int i = 0; i < n->n; i++) advance(&n->child[i]);
}

static void mul(float r[6], const float a[6], const float b[6]) {
    r[0] = a[0] * b[0] + a[2] * b[1]; r[1] = a[1] * b[0] + a[3] * b[1];
    r[2] = a[0] * b[2] + a[2] * b[3]; r[3] = a[1] * b[2] + a[3] * b[3];
    r[4] = a[0] * b[4] + a[2] * b[5] + a[4]; r[5] = a[1] * b[4] + a[3] * b[5] + a[5];
}

static void bounds(const Node *n, const float parent[6], float box[4]) {
    float m[6]; mul(m, parent, n->in.m);
    if (n->removed) return;
    if (n->in.is_clip) { for (int i = 0; i < n->n; i++) bounds(&n->child[i], m, box); return; }
    const Graphic *g = &graphics[n->in.ref];
    for (int c = 0; c < 4; c++) {
        float x = g->x + (c & 1 ? g->w : 0), y = g->y + (c & 2 ? g->h : 0);
        float X = m[0] * x + m[2] * y + m[4], Y = m[1] * x + m[3] * y + m[5];
        if (X < box[0]) box[0] = X;
        if (Y < box[1]) box[1] = Y;
        if (X > box[2]) box[2] = X;
        if (Y > box[3]) box[3] = Y;
    }
}

static const float IDENTITY[6] = {1, 0, 0, 1, 0, 0};

static bool hits_player(const Node *n, const float parent[6]) {
    if (!player) return false;
    float a[4] = {1e9f, 1e9f, -1e9f, -1e9f}, b[4] = {1e9f, 1e9f, -1e9f, -1e9f};
    bounds(n, parent, a);
    bounds(player, IDENTITY, b);
    return a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3];
}

static void find(Node *n) {
    for (int i = 0; i < n->n; i++) {
        Node *c = &n->child[i];
        if (c->in.behavior == B_PLAYER) player = c;
        if (root.frame == BOSS_FRAME && n == &root && c->in.is_clip && clips[c->in.ref].n == 26) boss = c;
    }
}

static void push_player(float d) {
    if (keys_held & K_UP) player->in.m[5] += d;
    if (keys_held & K_DOWN) player->in.m[5] -= d;
    if (keys_held & K_LEFT) player->in.m[4] += d;
    if (keys_held & K_RIGHT) player->in.m[4] -= d;
}

static void behave(Node *n, const float parent[6]) {
    if (n->removed) return;
    switch (n->in.behavior) {
    case B_WALL: if (hits_player(n, parent)) push_player(speed); break;
    case B_SLOW_WALL: if (hits_player(n, parent)) push_player(0.3f); break;
    case B_PLAYER:
        if (keys_held & K_UP) n->in.m[5] -= speed;
        if (keys_held & K_DOWN) n->in.m[5] += speed;
        if (keys_held & K_LEFT) n->in.m[4] -= speed;
        if (keys_held & K_RIGHT) n->in.m[4] += speed;
        break;
    case B_FOOD:
        if (hits_player(n, parent)) {
            for (int i = 0; i < n_sounds; i++) if (!strcmp(sounds[i].name, "eat")) snd_play(i, false);
            if (++food == food_limit) pending = root.frame + 1;
            n->removed = true;
        }
        break;
    case B_CROSS:
        if (hits_player(n, parent) && n->in.is_clip) {
            n->playing = false;
            if (n->frame + 1 < clips[n->in.ref].n) enter_frame(n, n->frame + 1);
        }
        break;
    case B_ANYKEY: if (keys_held) pending = root.frame + 1; break;
    case B_MASH:
        if ((keys_held & K_LEFT) && mash == 0) mash = 1;
        if ((keys_held & K_RIGHT) && mash == 1) {
            if (boss && boss->frame + 1 < clips[boss->in.ref].n) { boss->playing = false; enter_frame(boss, boss->frame + 1); }
            mash = 0;
        }
        break;
    }
    if (n->in.is_clip && !n->removed) {
        float m[6]; mul(m, parent, n->in.m);
        for (int i = 0; i < n->n; i++) behave(&n->child[i], m);
    }
}

static void goto_root(int frame) {
    if (frame < 0 || frame >= clips[0].n) return;
    shake = 0; shake_x = shake_y = 0;
    gfx_frame_changed();
    enter_frame(&root, frame);
}

void core_restart(void) {
    free_node(&root);
    snd_stop_all();
    memset(&root, 0, sizeof root);
    root.in.is_clip = true; root.in.alpha = 1;
    memcpy(root.in.m, IDENTITY, sizeof IDENTITY);
    food = mash = 0; speed = 1; pending = -1; player = boss = NULL;
    goto_root(1); /* title screen */
}

static float rnd(void) { return (float)rand() / (float)RAND_MAX; }

void core_tick(int keys) {
    keys_held = keys;
    advance(&root);
    player = boss = NULL;
    find(&root);
    for (int i = 0; i < root.n && pending < 0; i++) behave(&root.child[i], IDENTITY);
    if (shake > 0 && !safe_mode) {
        shake_x += rnd() * shake - rnd() * shake;
        shake_y += rnd() * shake - rnd() * shake;
    }
    if (pending >= 0) {
        int f = pending; pending = -1;
        goto_root(f);
    }
}

static void draw(const Node *n, const float parent[6], float alpha);

/* Masks are only used on the solid rectangle of the boss timer, so the masked
 * picture is simply resized to the visible part. */
static void draw_children(const Node *n, const float m[6], float alpha) {
    for (int i = 0; i < n->n; i++) {
        const Node *c = &n->child[i];
        if (c->in.behavior != B_MASK) { draw(c, m, alpha); continue; }
        float mask[4] = {1e9f, 1e9f, -1e9f, -1e9f};
        bounds(c, IDENTITY, mask);
        for (int k = (int)c->in.alpha; k > 0 && i + 1 < n->n; k--) {
            const Node *t = &n->child[++i];
            float b[4] = {1e9f, 1e9f, -1e9f, -1e9f};
            bounds(t, IDENTITY, b);
            float x0 = b[0] > mask[0] ? b[0] : mask[0], y0 = b[1] > mask[1] ? b[1] : mask[1];
            float x1 = b[2] < mask[2] ? b[2] : mask[2], y1 = b[3] < mask[3] ? b[3] : mask[3];
            if (x1 <= x0 || y1 <= y0) continue;
            float sx = (x1 - x0) / (b[2] - b[0]), sy = (y1 - y0) / (b[3] - b[1]);
            float fit[6] = {sx, 0, 0, sy, x0 - b[0] * sx, y0 - b[1] * sy}, r[6];
            mul(r, m, fit);
            draw(t, r, alpha);
        }
    }
}

static void draw(const Node *n, const float parent[6], float alpha) {
    if (n->removed || n->in.behavior == B_MASK) return;
    float m[6]; mul(m, parent, n->in.m);
    alpha *= n->in.alpha;
    /* walls are invisible (_alpha = 0 in the original) */
    if (alpha <= 0 || n->in.behavior == B_WALL || n->in.behavior == B_SLOW_WALL) return;
    if (!n->in.is_clip) { gfx_draw(n->in.ref, m, alpha); return; }
    /* Every strobing effect of the game is a very short looping clip (2 to 8
     * frames). In safe mode only its first picture is shown; game logic is unchanged. */
    const Clip *c = &clips[n->in.ref];
    if (safe_mode && n != &root && c->n >= 2 && c->n <= 8) {
        for (int i = 0; i < c->f[0].n_inst; i++) {
            const Inst *in = &c->f[0].inst[i];
            if (in->is_clip) continue;
            float r[6];
            mul(r, m, in->m);
            gfx_draw(in->ref, r, alpha * in->alpha);
        }
        return;
    }
    draw_children(n, m, alpha);
}

void core_set_safe(bool s) {
    safe_mode = s;
    if (s) shake_x = shake_y = 0;
}

void core_draw(void) { draw(&root, IDENTITY, 1); }
int core_root_frame(void) { return root.frame; }
bool core_ended(void) { return root.frame == clips[0].n - 1 || root.frame == 22; /* the two endings */ }
