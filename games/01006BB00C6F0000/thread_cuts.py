# The Legend of Zelda: Link's Awakening (01006BB00C6F0000): the replay scenario of the threading cut of this profile's main (patches.py CUTS; the race is
# described there), run by dm/tools/check_thread_cuts.py (rt: that module). The completion task is paused between its completion publication and its
# later release; a normal lifetime passes without the cut, only the late release fails, and the registered cut passes both. Not shipped code: a
# development check.
GAME = '01006BB00C6F0000'


def awakening(rt, path, patched, late):
    r = rt.Replay(path, GAME, patched)
    vm = r.vm
    world, manager, manager_vtable = rt.STATE, rt.STATE + 0x1000, rt.STATE + 0x2000
    task = world + 0xc8
    r.put(manager, manager_vtable)
    r.put(manager_vtable + 0xa0, rt.STOP)

    def rebuild():
        # Actual in-place construction and the subsequent mTm assignment in
        # the first world's step. The scene's getter supplies our manager.
        vm.reg_write(rt.UC_ARM64_REG_X22, world)
        vm.emu_start(rt.BASE + 0x157a4, rt.BASE + 0x157c0, count=20)
        vm.reg_write(rt.UC_ARM64_REG_X0, manager)
        vm.emu_start(rt.BASE + 0x157dc, rt.BASE + 0x157e0, count=1)
        assert r.get(task) == rt.BASE + 0x1c51308 and r.get(task + 0x10) == manager

    rebuild()
    if late:
        # The preceding worker has unlocked; main has constructed generation
        # two, but generation one's release has yet to run on another thread.
        rebuild()
    r.call(0x10cd070, task)
    if not late:
        rebuild()
    try:
        r.call(0x10ccf20, task)  # the following simulation removes a reference
        ok = vm.reg_read(rt.UC_ARM64_REG_X0) == manager and vm.reg_read(rt.UC_ARM64_REG_X1) == task
    except rt.UcError:
        if vm.reg_read(rt.UC_ARM64_REG_PC) != rt.BASE + 0x10ccf28 or r.get(task + 0x10) != 0:
            raise
        ok = False
    print(f'Awakening {"patched" if patched else "original"}: late={late}, mTm={r.get(task + 0x10):#x}, safe={ok}')
    return ok


def check(rt, path, original):
    """original: the original program is safe in both lifetimes (fails on the late release); else the normal lifetime passes and the late release fails
    without the cut, and both pass with it"""
    normal = awakening(rt, path, False, False)
    late = awakening(rt, path, False, True)
    if original:
        return normal and late
    fixed_normal, fixed_late = awakening(rt, path, True, False), awakening(rt, path, True, True)   # both run whatever the original gave
    return normal and not late and fixed_normal and fixed_late
