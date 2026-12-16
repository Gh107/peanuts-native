// Mali hardware-counter sampler for test runs (never shipped in the app).
// Usage: gpuctr [period_ms=1000] [windows=10]
// Prints one line per window: gpuctr t_ms= dt_ms= ext_rd_by= ext_wr_by= gpu_cy= frag_cy= tiler_cy=
#include <hwcpipe/gpu.hpp>
#include <hwcpipe/sampler.hpp>

#include <cerrno>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <thread>
#include <unistd.h>

static const hwcpipe_counter kCounters[] = {MaliExtBusRdBy, MaliExtBusWrBy, MaliGPUActiveCy, MaliFragActiveCy,
                                           MaliTilerActiveCy};
static const char *const kNames[] = {"ext_rd_by", "ext_wr_by", "gpu_cy", "frag_cy", "tiler_cy"};

int main(int argc, char **argv) {
    int period_ms = argc > 1 ? atoi(argv[1]) : 1000;
    int windows = argc > 2 ? atoi(argv[2]) : 10;
    if (period_ms <= 0 || windows <= 0) {
        fprintf(stderr, "usage: gpuctr [period_ms>0] [windows>0]\n");
        return 2;
    }

    // Raw open first, so a denial is reported with its errno (SELinux shows EACCES).
    int fd = open("/dev/mali0", O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        printf("gpuctr error=open_dev_mali0 errno=%d (%s)\n", errno, strerror(errno));
        return 1;
    }
    close(fd);

    hwcpipe::gpu gpu(0);
    if (!gpu) {
        printf("gpuctr error=gpu_probe\n");
        return 1;
    }
    printf("gpuctr gpu hwcpipe_id=%u cores=%u bus_width=%u\n", static_cast<unsigned>(gpu.get_product_id()),
           static_cast<unsigned>(gpu.num_shader_cores()), static_cast<unsigned>(gpu.bus_width()));

    // A counter this GPU lacks (5th Gen Mali has no MaliFragActiveCy) prints "na" instead of stopping the run.
    hwcpipe::sampler_config config(gpu);
    int added = 0;
    for (size_t i = 0; i < sizeof(kCounters) / sizeof(kCounters[0]); ++i) {
        if (std::error_code ec = config.add_counter(kCounters[i]))
            printf("gpuctr skip name=%s msg=%s\n", kNames[i], ec.message().c_str());
        else
            ++added;
    }
    if (added == 0) {
        printf("gpuctr error=no_counters\n");
        return 1;
    }

    hwcpipe::sampler<> sampler(config);
    if (std::error_code ec = sampler.start_sampling()) {
        printf("gpuctr error=start_sampling code=%d msg=%s\n", ec.value(), ec.message().c_str());
        return 1;
    }

    using clock = std::chrono::steady_clock;
    const auto t0 = clock::now();
    auto prev = t0;
    (void)sampler.sample_now(); // counters are deltas since the previous sample; this one sets the start
    for (int w = 0; w < windows; ++w) {
        std::this_thread::sleep_for(std::chrono::milliseconds(period_ms));
        const auto now = clock::now();
        if (std::error_code ec = sampler.sample_now()) {
            printf("gpuctr error=sample_now msg=%s\n", ec.message().c_str());
            prev = now; // the failed sample still ended this window
            continue;
        }
        printf("gpuctr t_ms=%lld dt_ms=%lld",
               static_cast<long long>(std::chrono::duration_cast<std::chrono::milliseconds>(now - t0).count()),
               static_cast<long long>(std::chrono::duration_cast<std::chrono::milliseconds>(now - prev).count()));
        prev = now;
        for (size_t i = 0; i < sizeof(kCounters) / sizeof(kCounters[0]); ++i) {
            hwcpipe::counter_sample s;
            if (sampler.get_counter_value(kCounters[i], s)) {
                printf(" %s=na", kNames[i]);
            } else if (s.type == hwcpipe::counter_sample::type::uint64) {
                printf(" %s=%llu", kNames[i], static_cast<unsigned long long>(s.value.uint64));
            } else {
                printf(" %s=%.0f", kNames[i], s.value.float64);
            }
        }
        printf("\n");
        fflush(stdout);
    }
    (void)sampler.stop_sampling();
    return 0;
}
