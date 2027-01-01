"""Replay the production upload glue with failures before the first and middle pieces."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
VK = ROOT / "engine/gfx/vk_android/vka_tex.c"


def between(code, start, end):
    i = code.index(start)
    return code[i:code.index(end, i)]


class TestVulkan(unittest.TestCase):
    def test_upload_recovery(self):
        code = VK.read_text(encoding="utf-8")
        program = r"""
#include <assert.h>
#include <stdint.h>
#include <stdbool.h>
#include <stdlib.h>
#include <stdatomic.h>
#include <string.h>
typedef int VkCommandBuffer;
typedef int VkImage, VkFormat, VkImageUsageFlags;
typedef struct {uint64_t size; int is_switch2;} Layout;
typedef struct {int target,flags;} Desc;
typedef int pool_t;
typedef struct {uint8_t *mem; Layout L; Desc d; int serial; pool_t *pool;} tex_t;
typedef struct {
    int upload_blocked,cpu_dirty,sb_ok,edged,gpu_owned,h,w,tf_up,cap_gen,track,span,serial,wt,tf,vtrack; pool_t *vpool;
    int vbind,vmin,tf_key,wbf_waiting,hash,head,up_fence,rsc,astc_transcode,inited; struct {int z;} m; struct {int bpb;} f;
    uint64_t stamp,gw_seen,rec_fence,vgen; uint8_t *mem,*snap; Layout L; Desc d;
} vka_img;
typedef struct {uint64_t seq,lo,hi;} PnGwEntryView;
typedef struct {size_t offset,bytes; int first,end;} PnTexRows;
static int fail, enabled, bands, gone, noted, unmapped, protections;
static struct {int follow_epoch,n_redo,follow_counts[2]; vka_img *redo[1]; _Atomic uint64_t recorded;} g_tc;
static uint64_t g_gw_over,g_rows_up,g_reup,g_gw_late;
static _Atomic uint64_t g_up_bytes,g_up_ns;
static struct {int skip;} vka_rs_st;
static uint8_t dst[4],src[4]={1,2,3,4};
#define NVN_TEXTURE_TARGET_BUFFER 10
#define TEX_LIVE_I32(k,d) enabled
#define TEX_LIVE_BOOL(k,d) 1
#define vka_hal_gw_rows() 0
#define vka_nan_on() 0
#define vka_fence_last() 0
#define nvn_dirty_now() 99
#define nvn_dirty_protect(p,n) (++protections)
#define nvn_dirty_since_span(...) 0
#define nvn_dirty_span(...) 1
#define img_edges_take(im) ((im)->edged=1)
#define mem_hash(...) 0
#define nvn_tex_layout(...) ((void)0)
#define pn_vkb_tex_pool_gone(im) gone
#define pn_vkb_tex_follow_ends(im) 0
#define nvn_sparse_gen() 81
#define nvn_sparse_protect(...) (++protections)
#define sparse_refresh(im,cb) upload_sparse(im,cb,!(im)->inited)
#define VK_NULL_HANDLE 0
#define dm_guest_unmapped(a,n) unmapped
#define unmapped_content(t,u) NULL
#define pn_tex_gw_buf_free(p,n) ((void)0)
#define pn_tex_gw_rows_locked(...) (r=(PnTexRows){0,4,0,4},1)
#define pn_tex_written_rows(...) (r0=0,r1=4,!bands)
#define pn_vkb_tex_takes_bands(...) bands
#define pn_tex_hot_try_promote(...) 0
#define pn_tex_hot_remove(...) ((void)0)
#define reup_note(...) ((void)0)
#define same_note(...) (++noted)
#define VLOG(...) ((void)0)
#define VRED_ONCE(...) ((void)0)
#define now_ns() 0
#define img_own(...) 1
#define rs_set_locked(...) 1
#define pn_vkb_tex_encode(...) 0
#define astc_demote_locked(...) 0
#define pn_vkb_tex_keep_demoted(...) ((void)0)
#define vka_barrier(cb) ((void)0)
static uint8_t *gw_content(const uint8_t *p,uint64_t n,uint64_t *seen,size_t *len) { *seen=9; return NULL; }
static int pn_vkb_tex_upload_starved(vka_img *im) {
    im->edged=im->sb_ok=0;
    im->upload_blocked=1;
    return 0;
}
// The Rust cache releases the image into the regular redo list when due.
static void due(vka_img *im) {
    assert(im->upload_blocked && !im->cpu_dirty && !g_tc.n_redo);
    im->upload_blocked=0;
    im->cpu_dirty=g_tc.n_redo=1;
    g_tc.redo[0]=im;
}
static int transfer(vka_img *im,const uint8_t *p,uint64_t *bytes) {
    for(int i=0;i<4;i++) { if(i==fail) return pn_vkb_tex_upload_starved(im); dst[i]=p[i]; (*bytes)++; }
    return 1;
}
#define pn_vkb_tex_upload_elements(im,cb,p,n,first,end,bytes) transfer(im,p,bytes)
#define pn_vkb_tex_upload_checked(im,t,cb,r0,r1,bytes) transfer(im,(t)->mem,bytes)
#define pn_vkb_tex_upload_bands(im,t,cb,lo,hi,old,bytes) (*(bytes)=0,transfer(im,(t)->mem,bytes))
BACKEND
TRACKING
DEMOTE
static int pn_vkb_tex_upload_mapped(vka_img *im,int cb,uint64_t gen,uint64_t stamp,bool all,bool bind) {
    assert(gen==17 && stamp==42 && !bind && protections);
    assert(all);  // retry the whole replacement even when no pages changed
    uint64_t bytes=0;
    return transfer(im,im->mem,&bytes);
}
SPARSE
HOT
// Replay the creation branch after same_shape or level_child has resolved a serial.
typedef struct {int content,follows,by_key,follows_first,empty;} PnTexFirst;
enum { ST_ZERO, ST_TRACK, ST_FILL, NVN_TEXTURE_FLAGS_IMAGE=4, PN_TF_FIRST=0, PN_TF_FIRST_EMPTY };
static int adds,first_uses,g_zwant;
static _Atomic int vka_rb_track,g_new_ns,g_new_n;
#define sparse_sampled(...) 0
#define sparse_base(...) 0
#define pn_vkb_tex_linger_prune() ((void)0)
#define pn_vkb_tex_prune_draw() ((void)0)
#define pn_tex_map_del(...) 0
#define first_mode(...) ((PnTexFirst){ST_TRACK})
#define soft_want(...) 0
#define pn_vkb_vpool_spill_has(...) 0
#define img_create_gl(...) NULL
#define img_create(...) fresh
#define MEM_SH(...) ((void)0)
#define soft_note(...) abort()
#define pn_vkb_tex_reuse_storage(...) ((void)0)
#define live_add(im) (++adds)
#define pn_vkb_rb_created_locked(...) abort()
#define pn_vkb_tex_alias_made(...) ((void)0)
#define big_note(...) ((void)0)
#define ds_here(...) 1
#define vka_rp_cb() 0
#define vka_up_begin() 0
#define img_first_use(im,t,cb,mode) (++first_uses,(im)->inited=1)
#define vka_up_point(...) abort()
#define vka_up_end() abort()
static vka_img *resolve(vka_img *im, vka_img *fresh, tex_t *t) {
    int cb=1, throttle=0;
CREATE
    return im;
}
static int redo(int cb) {
REDO
    return n_up;
}
static void cpu(vka_img *im,tex_t t,int cb) {
    int wbf=0; size_t lo=0,hi=4; uint64_t g_wbf_up=0;
    do {
CPU
    } while(0);
}
static void gpu(vka_img *im,tex_t t,int cb) {
    PnGwEntryView write={7,0,4}, *w=&write;
    uint64_t done=1;
    do {
GPU
    } while(0);
}
enum route { CPU_ROWS, CPU_BANDS, HOT_ROWS, GPU_ROWS, GPU_WHOLE, CPU_REDO, FIRST_USE, ASTC_DEMOTE };
int main(void) {
    for(int route=CPU_ROWS;route<=ASTC_DEMOTE;route++) for(int piece=0;piece<=2;piece+=2) {
        vka_img im={.h=4,.w=1,.f={1},.sb_ok=1,.edged=1,.mem=src,.L={4},.d={10},.stamp=42,.track=1};
        tex_t t={src,{4},{10}};
        fail=piece; noted=protections=0; enabled=route==GPU_ROWS; bands=route==CPU_BANDS;
        memset(dst,0,4); g_tc.recorded=55;
        if(route==HOT_ROWS) {
            hot_cb_t h={&im,1};
            assert(!hot_up(&h,0,4,false));
            assert(!hot_up(&h,0,0,true));  // tracker demotion must not restamp
        } else if(route==GPU_ROWS || route==GPU_WHOLE) gpu(&im,t,1);
        else if(route==CPU_REDO) {
            im.cpu_dirty=1; g_tc.n_redo=1; g_tc.redo[0]=&im; assert(!redo(1));
        } else if(route==FIRST_USE) assert(!upload_all(&im,&t,1));
        else if(route==ASTC_DEMOTE) {
            adds=first_uses=0;
            assert(resolve(NULL,&im,&t)==&im && im.inited);
            astc_demote_fill_locked(&im,1,"test",0,0,0,1);
            assert(!im.inited);
            t.serial++;
            assert(resolve(&im,NULL,&t)==&im);
            assert(adds==1 && first_uses==1 && !im.inited);
        }
        else cpu(&im,t,1);
        assert(!im.gw_seen && !im.edged && !im.sb_ok && !im.cpu_dirty && im.upload_blocked);
        assert(!noted && im.stamp==42 && !im.cap_gen && dst[0]==(piece?1:0));
        assert(!redo(1) && im.upload_blocked);
        due(&im);
        assert(!redo(1) && !im.cap_gen && im.upload_blocked && !im.gw_seen && im.stamp==42 && im.rec_fence==55);
        if(route==ASTC_DEMOTE) assert(!im.inited);
        assert(!redo(1));
        due(&im);
        src[0]=5;
        fail=-1;
        assert(redo(1)==1 && !redo(1));
        if(route==ASTC_DEMOTE) assert(im.inited);
        assert(!memcmp(src,dst,4) && im.cap_gen==1 && im.stamp==99 && im.edged && protections);
        assert(!im.cpu_dirty && !im.upload_blocked && im.gw_seen==9);
        src[0]=1;
    }
    vka_img sparse={.mem=src,.vtrack=1,.stamp=42,.vgen=17};
    protections=0;
    fail=2;
    assert(!upload_sparse(&sparse,1,1));
    due(&sparse);
    assert(!redo(1) && !sparse.cap_gen && sparse.vgen==17 && sparse.stamp==42);
    due(&sparse);
    fail=-1;
    assert(redo(1)==1 && sparse.cap_gen==1 && sparse.inited && sparse.vgen==81 && sparse.stamp==99);
    assert(!memcmp(src,dst,4));
    vka_img im={.mem=src,.L={4},.d={10},.track=1};
    tex_t t={src,{4},{10}};
    astc_demote_fill_locked(&im,1,"test",0,0,0,1);
    assert(im.inited && im.cap_gen==1 && !im.upload_blocked);
    im.inited=im.cap_gen=0;
    unmapped=1;
    assert(!upload_all(&im,&t,1) && im.upload_blocked);
    gone=1;
    due(&im);
    assert(!redo(1) && !im.cpu_dirty && !im.cap_gen);
}
"""
        snippets = {
            "CREATE": between(code[code.index('VLOG("share miss: frame'):], "        if (!im) {", "\n    }\n    if (im) { im->last_frame"),
            "SPARSE": between(code, "static int upload_sparse(", "// A GPU-written sparse texture"),
            "BACKEND": between(code, "static int upload_(vka_img *im", "static int astc_demote_locked(vka_img *im")
                       + between(code, "static int upload_(vka_img *im, const tex_t *t, VkCommandBuffer cb, uint64_t *nbytes) {",
                                 "// The object each serial"),
            "TRACKING": between(code, "static int upload_all(vka_img *im", "static int astc_demote_locked("),
            "DEMOTE": between(code, "static void astc_demote_fill_locked(vka_img *im, VkCommandBuffer cb, const char *why, VkImage oi, VkFormat ovk, VkImageUsageFlags ou, int oin) {",
                             "int vka_tex_demote_astc("),
            "HOT": between(code, "typedef struct { vka_img *im; VkCommandBuffer cb; } hot_cb_t;", "static _Atomic int g_cap_freeze_tex;"),
            "REDO": between(code, "    int n_up = 0;\n    for (int i = 0; i < g_tc.n_redo;", "    PnVkbRegionCopies regions"),
            "CPU": between(code, "            int rp = !pn_tex_hot_try_promote", "        }\n    }\n    reup_print()"),
            "GPU": between(code, "                    int rows = upload_gw_rows", "                    g_gw_late++;"),
        }
        for key, implementation in snippets.items():
            program = program.replace("\n" + key + "\n", "\n" + implementation + "\n")
        compiler = ["cc"] if shutil.which("cc") else ["zig", "cc"]
        if not shutil.which(compiler[0]):
            self.skipTest("requires a native C compiler")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "probe.c"
            path.write_text(program, encoding="utf-8")
            exe = Path(tmp) / "probe.exe"
            subprocess.run(compiler + ["-std=c11", str(path), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)

    @unittest.skipUnless(shutil.which("rustc"), "requires rustc")
    def test_buffer_staging(self):
        """Execute the Rust buffer copy loop, including its padded last row."""
        parts = (ROOT / "crates/rt-vk-backend/src/texture/upload/parts.rs").read_text(encoding="utf-8")
        program = r"""
#![allow(dead_code,non_snake_case)]
use std::cell::{Cell,RefCell};
type Handle = usize;
#[derive(Debug, PartialEq)]
enum UploadError { NoMemory, Interrupted }
type Completion = Result<(), UploadError>;
const BUFFER_PIECE:usize = 8;
#[derive(Default)]
struct BufferImageCopy {
    buffer_offset:u64, row_length:u32, image_height:u32, aspect:u32,
    layers:u32, offset:[i32;3], extent:[u32;3], level:u32
}
struct Format { bpb:u8 }
struct PnTexImg { w:u32,h:u32,serial:u64,f:Format,aspect:u32 }
struct Scratch { ptr:*mut u8, offset:u64, buffer:usize }
struct Tex { scratch:*mut u8, calls:Cell<u32>, stop:u32, fail:u32, dst:RefCell<Vec<u8>> }
impl Tex {
    fn scratch(&self,n:usize,_:usize) -> Option<Scratch> {
        assert!(n<=8);
        let k=self.calls.get()+1;
        self.calls.set(k);
        (k!=self.fail).then_some(Scratch{ptr:self.scratch,offset:0,buffer:1})
    }
    fn go_on(&self,c:usize) -> Option<usize> { (self.stop!=self.calls.get()).then_some(c) }
    fn copy_in(&self,_:usize,_:usize,_:&PnTexImg,r:&[BufferImageCopy]) {
        let n=(r[0].row_length*r[0].image_height) as usize;
        self.dst.borrow_mut().extend_from_slice(unsafe{std::slice::from_raw_parts(self.scratch,n)});
    }
    PRODUCTION
}
fn main(){
    let src=[7u8;17];
    let im=PnTexImg{w:4,h:5,serial:1,f:Format{bpb:1},aspect:1};
    for (fail,stop,expected) in [(1,0,0),(2,0,8),(0,2,16),(0,3,20),(0,0,20)] {
        let mut buf=[0xff;8];
        let tex=Tex{scratch:buf.as_mut_ptr(),calls:Cell::new(0),stop,fail,dst:Default::default()};
        let mut n=0;
        let done=unsafe{tex.buffer_rows(&im,1,src.as_ptr(),src.len(),[0,5],&mut n)};
        assert_eq!(done, if fail!=0 { Err(UploadError::NoMemory) }
                         else if stop!=0 { Err(UploadError::Interrupted) } else { Ok(()) });
        assert_eq!(n,expected);
        let mut padded=src.to_vec();
        padded.resize(20,0);
        assert_eq!(*tex.dst.borrow(),padded[..n as usize]);
    }
}
"""
        program = program.replace("PRODUCTION", between(parts, "unsafe fn buffer_rows(", "    /// Rows of a level"))
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "probe.rs"
            path.write_text(program, encoding="utf-8")
            exe = Path(tmp) / "probe.exe"
            subprocess.run(["rustc", "--edition=2024", str(path), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)
