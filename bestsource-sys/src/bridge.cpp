#include "videosource.h"
#include <cstdio>
extern "C" {
#include <libavutil/imgutils.h>
#include <libswscale/swscale.h>
}

struct Source {
    BestVideoSource video;
    SwsContext *scale = nullptr;
    std::vector<uint8_t> rgb;

    explicit Source(const char *path)
        : video(std::filesystem::u8path(path), false, std::nullopt, -1, 0, 0,
                bcmAutoSubTree, {}, nullptr) {
        scale = sws_alloc_context();
        if (!scale) throw std::bad_alloc();
    }
    ~Source() { sws_free_context(&scale); }
};

template<class F>
static auto protect(char *error, size_t capacity, F run) noexcept -> decltype(run()) {
    try {
        return run();
    } catch (const std::exception &e) {
        std::snprintf(error, capacity, "%s", e.what());
    } catch (...) {
        std::snprintf(error, capacity, "Unknown BestSource exception");
    }
    return nullptr;
}

extern "C" Source *crocus_bs_open(const char *path, char *error, size_t capacity) noexcept {
    return protect(error, capacity, [&] { return new Source(path); });
}

extern "C" void crocus_bs_close(Source *source) noexcept {
    delete source;
}

extern "C" int64_t crocus_bs_count(const Source *source) noexcept {
    return source->video.GetVideoProperties().NumFrames;
}

extern "C" const uint8_t *crocus_bs_seek(Source *source, int64_t index,
        int *width, int *height, char *error, size_t capacity) noexcept {
    return protect(error, capacity, [&] {
        std::unique_ptr<BestVideoFrame> frame(source->video.GetFrame(index));
        if (!frame) throw std::runtime_error("BestSource could not decode the requested frame");
        const AVFrame *input = frame->GetAVFrame();
        auto release = [](AVFrame *f) { av_frame_free(&f); };
        std::unique_ptr<AVFrame, decltype(release)> output(av_frame_alloc(), release);
        if (!output) throw std::bad_alloc();
        output->format = AV_PIX_FMT_RGB24;
        output->width = input->width;
        output->height = input->height;
        const int size = av_image_get_buffer_size(AV_PIX_FMT_RGB24, input->width, input->height, 1);
        if (size <= 0 || sws_scale_frame(source->scale, output.get(), input) < 0)
            throw std::runtime_error("Failed to convert frame to RGB24");
        source->rgb.resize(size);
        if (av_image_copy_to_buffer(source->rgb.data(), size, output->data, output->linesize,
                                    AV_PIX_FMT_RGB24, input->width, input->height, 1) != size)
            throw std::runtime_error("Failed to copy RGB pixels");
        *width = input->width;
        *height = input->height;
        return source->rgb.data();
    });
}
