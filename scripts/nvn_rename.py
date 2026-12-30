#!/usr/bin/env python3
"""Rename the NVN layer's GPU backend interface: nvn_mtl.h -> nvn_gpu.h, mtl_<name> -> gpb_<name>.

Run from the root of a peanuts-native checkout (dev, or a pull request's branch rebased on the rename):
    python3 scripts/nvn_rename.py            rewrite the tracked files in place (and git mv the header when it is still there)
    python3 scripts/nvn_rename.py --check    list the files it would change, change nothing

What it touches:
  - C sources and headers (.c .h .inc .cpp .S), the test Makefiles, and the Python tests that embed C (packer/tests, tests):
    every NAMES identifier, whole word.
  - Text (.md .tsv .py comments in games/game.py and the rest): only lines that do not speak of Metal, the Mac or iOS
    (those describe the removed Apple host, whose functions had these names; they keep the old ones).
What it never touches: the shader chain's inputs (dmsh_chain.FILES, vk_android_build.VK_FILES, xlate_tree.files()),
third_party/, games/<title ID>/ (profiles and game notes), binaries, and the names in KEEP.
"""
import ast, os, re, subprocess, sys

NAMES = '''acquire_fence addr alias_drop_pool  cpu_tex_count create_ns create_stats   display_hz drain
drawable_ns_take event_cpu_signal exec exec_rest  finish fps_target frame_extra gpu_extra gpu_ms gpu_span has_window
hybrid_stats init last_fence link_active link_rate link_stalled link_tick link_wait_tick link_wait_ticks link_wait_vsync pkg_stats
pool_add pool_del pool_need pool_place prepare present presented_time  present_flush present_progress 
present_test_stall present_wait prog_forget prog_prefetch prog_release pso_line queue_activate queue_forget queue_wait_fence
read_texels reg_image reg_samp reg_tex reg_tex_gone res_count res_counts res_snapshot  set_depth_zero set_frame
set_origin_lower_left set_present_origin_lower_left set_queue_origin_lower_left set_tex_pool_n snap_acquire_wait snap_on stats
sub_begin sub_commit sub_copy sub_counter sub_event sub_fill sub_index tex_cpu_written tex_flushed tex_gpu_owned tex_init
tex_release tex_write_region upload_bytes upload_ns_take wait wait_acq warm_wait xv_window_tex'''.split()
# Kept on purpose: mtl_frame is a key of the capture's kv file (rt-vk-backend diag/host/capture.rs), mtl_bw a log line of the Metal host kept in test fixtures,
# mtl_mem_stat and the rest exist only in notes about the removed Metal host. The declarations of mtl_device, mtl_device_classic, mtl_ext_tex,
# mtl_present_ext, mtl_res_stats, mtl_barrier_stats and mtl_present_qos were deleted (never defined on Android): a pull request that uses one fails to link.
KEEP = {'frame', 'bw', 'mem_stat', 'device', 'device_classic', 'ext_tex', 'present_ext', 'res_stats', 'barrier_stats', 'present_qos'}
assert not KEEP & set(NAMES)

ID = re.compile(r'\bmtl_(' + '|'.join(sorted(NAMES, key=len, reverse=True)) + r')\b')
HDR = re.compile(r'\bnvn_mtl\.h\b')
APPLE = re.compile(r'Metal|MTL|\bMac\b|macOS|iOS|iPhone|iPad|Apple|Xcode|nvn_mtl\.m|\.m\b|Objective-C')
SELF = 'scripts/nvn_rename.py'
CODE_EXT = ('.c', '.h', '.inc', '.cpp', '.S')
TEXT_EXT = ('.md', '.tsv', '.py', '.txt')


def chain_inputs():
    sys.path.insert(0, 'packer')
    import dmsh_chain, xlate_tree
    m = re.search(r"VK_FILES = (\[[^\]]*\])", open('packer/vk_android_build.py').read())
    if not m: sys.exit('nvn_rename: VK_FILES not found in packer/vk_android_build.py')
    return set(dmsh_chain.FILES) | set(ast.literal_eval(m.group(1))) | set(xlate_tree.files())


def sub(s):
    return HDR.sub('nvn_gpu.h', ID.sub(r'gpb_\1', s))


def main():
    os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..'))
    check = '--check' in sys.argv
    skip = chain_inputs()
    files = subprocess.run(['git', 'ls-files'], capture_output=True, text=True, check=True).stdout.split('\n')
    changed = []
    for f in files:
        if not f or f in skip or f == SELF or f.startswith('third_party/') or re.match(r'games/[0-9A-F]{16}/', f): continue
        name = os.path.basename(f)
        code = f.endswith(CODE_EXT) or name == 'Makefile' or (f.endswith('.py') and re.match(r'(packer/)?tests/', f))
        if not code and not f.endswith(TEXT_EXT): continue
        try: old = open(f, encoding='utf-8').read()
        except (UnicodeDecodeError, FileNotFoundError): continue
        if code: new = sub(old)
        else: new = ''.join(l if APPLE.search(l) else sub(l) for l in old.splitlines(True))
        if new != old:
            changed.append(f)
            if not check:
                with open(f, 'w', encoding='utf-8', newline='') as o: o.write(new)
    if os.path.exists('engine/gfx/nvn/nvn_mtl.h'):
        changed.append('engine/gfx/nvn/nvn_mtl.h -> nvn_gpu.h')
        if not check: subprocess.run(['git', 'mv', 'engine/gfx/nvn/nvn_mtl.h', 'engine/gfx/nvn/nvn_gpu.h'], check=True)
    print('\n'.join(changed)); print(len(changed), 'files', '(check only)' if check else 'changed')


if __name__ == '__main__':
    main()
