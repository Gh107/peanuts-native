// Host test of the UiSink hooks in shim/video_core/dsmod/aux_routing.h (the PNRT hunks).
//
// On this host the page reaches the screen through the sink alone: nothing calls TakeUi, so the
// accumulated dirty box (ui_dirty) is never consumed. A partial publish must hand the sink the box
// of that publish, not everything accumulated since the first whole-page publish. A whole-page
// publish hands it the box its tile diff found (the whole page on the first one or a resize), and
// the sink's copy of the page must still match the runtime's after every publish.
//
//   aux_sink_test          exit 0 = every check passed
#include <array>
#include <cstdio>
#include <memory>
#include <vector>

#include "video_core/dsmod/aux_routing.h"

namespace {

struct Seen {
    int full{};
    int partial{};
    std::array<s32, 4> last{};
    u64 last_area{};
    // The host's copy of the page, kept the way rt-companion's host/page.rs keeps it: a size change
    // starts a fresh whole copy, otherwise only the handed box is copied.
    std::vector<u32> mirror;
    u32 mirror_w{}, mirror_h{};
};

void CopyBox(Seen& seen, u32 w, u32 h, const u32* px, s32 x0, s32 y0, s32 rw, s32 rh) {
    if (w != seen.mirror_w || h != seen.mirror_h) {
        seen.mirror.assign(static_cast<size_t>(w) * h, 0);
        seen.mirror_w = w;
        seen.mirror_h = h;
        x0 = 0;
        y0 = 0;
        rw = static_cast<s32>(w);
        rh = static_cast<s32>(h);
    }
    for (s32 y = y0; y < y0 + rh; ++y) {
        for (s32 x = x0; x < x0 + rw; ++x) {
            const size_t i = static_cast<size_t>(y) * w + static_cast<size_t>(x);
            seen.mirror[i] = px[i];
        }
    }
}

void OnFull(void* user, u32 w, u32 h, const u32* px) {
    auto& seen = *static_cast<Seen*>(user);
    seen.full++;
    CopyBox(seen, w, h, px, 0, 0, static_cast<s32>(w), static_cast<s32>(h));
}

void OnPartial(void* user, u32 w, u32 h, const u32* px, const s32 rect[4]) {
    auto& seen = *static_cast<Seen*>(user);
    seen.partial++;
    seen.last = {rect[0], rect[1], rect[2], rect[3]};
    seen.last_area = static_cast<u64>(rect[2]) * static_cast<u64>(rect[3]);
    CopyBox(seen, w, h, px, rect[0], rect[1], rect[2], rect[3]);
}

int failures = 0;

void Check(bool ok, const char* what) {
    std::printf("aux_sink_test: %s: %s\n", ok ? "ok" : "FAILED", what);
    failures += !ok;
}

} // namespace

int main() {
    constexpr u32 W = 1240, H = 1080;
    auto aux = std::make_unique<VideoCore::DSMod::AuxRouting>();
    Seen seen;
    aux->SetUiSink({&seen, &OnFull, &OnPartial, nullptr});

    std::vector<u32> page(static_cast<size_t>(W) * H, 0xFF102030u);
    aux->PublishUi(W, H, page);
    Check(seen.full == 0 && seen.partial == 1 && seen.last == std::array<s32, 4>{0, 0, W, H},
          "the first whole-page publish reaches the sink once, as the whole page");

    // Three small partial publishes at different places, each changing its pixels.
    const std::array<std::array<s32, 4>, 3> rects{{{100, 200, 48, 32}, {600, 500, 64, 64}, {1100, 1000, 40, 24}}};
    u32 colour = 0xFFE06060u;
    for (const auto& rect : rects) {
        for (s32 y = rect[1]; y < rect[1] + rect[3]; ++y) {
            for (s32 x = rect[0]; x < rect[0] + rect[2]; ++x) {
                page[static_cast<size_t>(y) * W + static_cast<size_t>(x)] = colour;
            }
        }
        colour += 0x00101010u;
        const int before = seen.partial;
        aux->PublishUiPartial(W, H, page, rect);
        std::printf("aux_sink_test: partial publish [%d,%d,%d,%d] -> sink [%d,%d,%d,%d]\n", rect[0],
                    rect[1], rect[2], rect[3], seen.last[0], seen.last[1], seen.last[2],
                    seen.last[3]);
        Check(seen.partial == before + 1, "a partial publish reaches the sink once");
        // The sink's box holds the publish's rect and is no larger than it (the tile diff may
        // trim it to the pixels that changed, never widen it past the rect asked for).
        const bool inside = seen.last[0] >= rect[0] && seen.last[1] >= rect[1] &&
                            seen.last[0] + seen.last[2] <= rect[0] + rect[2] &&
                            seen.last[1] + seen.last[3] <= rect[1] + rect[3];
        Check(inside && seen.last_area > 0, "the sink is handed this publish's box, not the accumulated one");
    }

    // A publish that changes nothing does not reach the sink, and leaves the next one's box alone.
    const int before = seen.partial;
    aux->PublishUiPartial(W, H, page, rects[0]);
    Check(seen.partial == before, "an unchanged partial publish is not forwarded");
    Check(seen.mirror == page, "the sink's copy matches the page after the partial publishes");

    // A whole-page redraw that changes one small number hands the sink only the changed box.
    for (s32 y = 40; y < 52; ++y) {
        for (s32 x = 300; x < 320; ++x) {
            page[static_cast<size_t>(y) * W + static_cast<size_t>(x)] = 0xFF00FF00u;
        }
    }
    aux->PublishUi(W, H, page);
    std::printf("aux_sink_test: whole-page redraw -> sink [%d,%d,%d,%d]\n", seen.last[0],
                seen.last[1], seen.last[2], seen.last[3]);
    Check(seen.partial == before + 1 && seen.last[0] <= 300 && seen.last[1] <= 40 &&
              seen.last[0] + seen.last[2] >= 320 && seen.last[1] + seen.last[3] >= 52 &&
              seen.last_area < static_cast<u64>(W) * H / 4,
          "a whole-page redraw hands the sink its changed box, not the page");
    Check(seen.mirror == page, "the sink's copy matches the page after the redraw");
    const int unchanged = seen.partial;
    aux->PublishUi(W, H, page);
    Check(seen.partial == unchanged, "an identical whole-page redraw is not forwarded");

    // A resize sends the whole new page.
    std::vector<u32> small(static_cast<size_t>(640) * 480, 0xFF445566u);
    aux->PublishUi(640, 480, small);
    Check(seen.last == std::array<s32, 4>{0, 0, 640, 480} && seen.mirror == small,
          "a resized publish hands the sink the whole new page");
    aux->PublishUi(W, H, page);

    // TakeUi still sees everything accumulated (the consumer path of a host that uses it).
    std::vector<u32> out;
    u32 w{}, h{};
    u64 serial{};
    Check(aux->TakeUi(out, w, h, serial) && w == W && h == H && out == page,
          "TakeUi returns the whole current page");

    std::printf("aux_sink_test: %s\n", failures == 0 ? "OK" : "FAILED");
    return failures == 0 ? 0 : 1;
}
