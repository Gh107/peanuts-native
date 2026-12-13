// PEANUTS: the stages a BindProgram record replaces at replay (engine/gfx/vk_android/vka_bindprog.h; vka_draw.c vka_state_op OP_BIND_PROGRAM).
#include <assert.h>
#include <stdio.h>
#include "../../gfx/vk_android/vka_bindprog.h"

// The replay's per-stage table as vka_state_op keeps it: 0 = nothing bound, else a program's number
static void bind(int bst[8], int prog, unsigned stages, int has_vs) {
    unsigned m = vka_bindprog_mask(stages, prog != 0, 1, has_vs, 0);
    for (int st = 0; st < 8; st++) if (st != 5 && (m >> st & 1)) bst[st] = prog;
}

int main(void) {
    // A program with every stage's shader, or a vertex shader: all asked stages replaced (Mario, Engage: one program, vertex | fragment)
    assert(vka_bindprog_mask(0x1f, 1, 1, 1, 0) == 0x1f);
    assert(vka_bindprog_mask(0x3, 1, 1, 1, 0) == 0x3);
    // A pixel-only program bound with all graphics bits (nn::gfx without separation): the vertex stage stays, the others are replaced
    assert(vka_bindprog_mask(0x1f, 1, 1, 0, 0) == 0x1e);
    // Fragment only: unchanged
    assert(vka_bindprog_mask(0x2, 1, 1, 0, 0) == 0x2);
    // A null program unbinds the stages it is bound to (Metroid Dread's BindProgram(null, fragment); a null vertex bind as before)
    assert(vka_bindprog_mask(0x2, 0, 0, 0, 0) == 0x2);
    assert(vka_bindprog_mask(0x1f, 0, 0, 0, 0) == 0x1f);
    // Stages not known (a shader not in the library, no library): replaced as before
    assert(vka_bindprog_mask(0x1f, 1, 0, 0, 0) == 0x1f);
    // NVN2 mesh program (task / mesh bits): replaced as asked
    assert(vka_bindprog_mask(0xc3, 1, 1, 0, 1) == 0xc3);
    // Compute is its own binding, never a graphics stage
    assert(vka_bindprog_mask(0x20, 1, 1, 0, 0) == 0);
    assert(vka_bindprog_mask(0x3f, 1, 1, 0, 0) == 0x1e);

    // Captain Tsubasa: Rise of New Champions: vertex program 1, pixel program 2, each bound with 0x1f, for every draw. Stages 2-4 hold the pixel program, which has no
    // shader there: disabled
    int bst[8] = {0};
    for (int draw = 0; draw < 3; draw++) {
        bind(bst, 1, 0x1f, 1); bind(bst, 2, 0x1f, 0);
        assert(bst[0] == 1 && bst[1] == 2 && bst[2] == 2 && bst[3] == 2 && bst[4] == 2);
    }
    // The next draw's vertex program replaces it; a tessellation stage left over from another program is disabled by the pixel program
    bst[3] = 9; bind(bst, 3, 0x1f, 1); bind(bst, 2, 0x1f, 0);
    assert(bst[0] == 3 && bst[1] == 2 && bst[3] == 2);
    // A depth prepass: one vertex + pixel program, then BindProgram(null, fragment): the vertex shader alone
    bind(bst, 4, 0x1f, 1); bind(bst, 0, 0x2, 0);
    assert(bst[0] == 4 && !bst[1]);
    puts("t_android_bindprog: ok");
    return 0;
}
