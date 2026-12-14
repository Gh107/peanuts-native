// PEANUTS: the graphics stages a BindProgram record replaces at replay (vka_draw.c vka_state_op OP_BIND_PROGRAM), apart from the device state so a host test can run it
// (engine/host/tests/t_android_bindprog.c).
// NVN's BindProgram(program, stageBits) binds the program's shader for each stage in stageBits and disables a stage the program has no shader for. On Maxwell the vertex
// stage (VertexB) cannot be disabled: its enable bit is ignored and the vertex shader bound before stays (Ryujinx / yuzu treat VertexB as always enabled). nn::gfx binds a
// shader made without separation (ShaderInfo flags bit 0 clear) with all graphics stage bits (0x1f): Captain Tsubasa: Rise of New Champions (Tamsoft, SDK 9.3.0) has
// a one-stage program per BNSH (a vertex-only one, a pixel-only one) and binds the vertex program, then the pixel program, each with 0x1f. Replacing the vertex stage
// with the pixel program left every draw without a vertex shader. So the vertex stage keeps its program when the new program is known to have no vertex shader (the
// other stages are replaced: a stage's null or absent shader disables it, as Metroid Dread's depth prepass needs).
#pragma once

#define VKA_BINDPROG_COMPUTE 0x20u   // NVN_SHADER_STAGE_COMPUTE_BIT: its own binding (d->cprog), never a graphics stage

// stages: the record's NVN stage bits. prog: a program (not null) is bound. known: its shaders were resolved and none is missing from the library (so its stages are
// known). has_vs: it has a vertex shader (a refused one counts). has_mesh: it has a task or mesh shader (NVN2: a mesh program's stages are left as they were bound).
// → the graphics stage bits whose binding the record replaces
static inline unsigned vka_bindprog_mask(unsigned stages, int prog, int known, int has_vs, int has_mesh) {
    unsigned m = stages & ~VKA_BINDPROG_COMPUTE;
    if (prog && known && !has_vs && !has_mesh) m &= ~1u;   // the vertex stage cannot be disabled: it keeps the program bound before
    return m;
}
