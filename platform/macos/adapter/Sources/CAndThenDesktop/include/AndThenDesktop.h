#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// Byte spans are borrowed only for the duration of the respective call.
typedef struct { const uint8_t *bytes; size_t length; } AndThenMediaBytes;
typedef struct { double x, y, width, height; } ATRect;

// One AVFoundation output plane per decoder. All operations are on the
// main thread. The borrowed plane remains valid up to release. Each open
// replaces its old observer; an event refers only to its original ticket.
typedef struct {
    double seconds, duration;
    bool ready, failed, playing, advancing, muted, looping;
} AndThenAVFacts;
enum { AT_AV_STOP, AT_AV_READ, AT_AV_PLAY, AT_AV_PAUSE, AT_AV_MUTE, AT_AV_LOOP, AT_AV_SEEK, AT_AV_SEEK_PLAY };
enum { AT_AV_CHANGED, AT_AV_ENDED, AT_AV_FAILED };
typedef struct { void *decoder; void *plane; } AndThenAVOutput;
typedef void (*AndThenAVEvent)(uint64_t ticket, uint8_t event, AndThenAVFacts facts);
typedef struct {
    AndThenAVOutput (*create)(void);
    bool (*open)(void *decoder, AndThenMediaBytes path, uint64_t ticket,
                 bool muted, bool looping, AndThenAVEvent event);
    AndThenAVFacts (*apply)(void *decoder, uint8_t op, double value);
    void (*release)(void *decoder);
} AndThenAVDevice;
typedef void (*AndThenMovieResult)(void *owner, bool valid, double width, double height, const void *cover);
// Create on the main thread. The Rust worker performs one protected,
// packed BGRA frame at a time. The native reader asks about each top-left
// normalized box before accessing text or descriptor bytes. All callbacks
// are synchronous. Cancellation can race perform; release follows both.
typedef struct {
    AndThenMediaBytes text, words;
    ATRect bounds;
    uint8_t version;
} AndThenVisionHit;
typedef bool (*AndThenAllow)(void *, ATRect);
typedef void (*AndThenHit)(void *, AndThenVisionHit);
typedef void (*AndThenVisionError)(void *, AndThenMediaBytes);
typedef struct {
    void *(*create)(bool text);
    bool (*perform)(void *request, AndThenMediaBytes bgra, uint32_t width, uint32_t height,
                    void *owner, AndThenAllow allow, AndThenHit emit, AndThenVisionError issue);
    void (*cancel)(void *request);
    void (*release)(void *request);
} AndThenVisionDevice;
typedef struct {
    AndThenVisionDevice vision;
    // AVFoundation owns only the video plane. Probe consumes a borrowed
    // path synchronously, then calls complete exactly once, even on cancel.
    AndThenAVDevice video;
    void *(*probe)(AndThenMediaBytes path, bool cover, void *owner, AndThenMovieResult complete);
    void (*release_probe)(void *task);
} AndThenMediaPorts;
// Native resources are attached only after the application has bound its
// own storage. The adapter receives no path, credentials or read capability.
typedef struct {
    // Each synchronous event carries an available native tag or a probe error.
    void (*vision_languages)(bool fast, void *sink, void (*emit)(void *, bool, AndThenMediaBytes));
    bool (*connect)(int8_t vision_mode, const AndThenMediaBytes *tags, size_t count);
    AndThenMediaPorts media;
} AndThenHost;

// Main-thread ScreenCaptureKit device. Input spans last only for the call.
// Images are borrowed CGImageRefs in request order. A successful desktop
// capture yields one image per display followed by one per isolated window.
typedef struct {
    uint32_t id, width, height;
} ATCameraDisplay;
typedef struct {
    // Time remaining to issue a frame request. UINT64_MAX disables the deadline.
    void (*desktop)(uint64_t ticket, const ATCameraDisplay *displays, size_t display_count,
                    const uint32_t *isolated, size_t isolated_count,
                    const uint32_t *excluded, size_t excluded_count, uint64_t remaining_ns);
    void (*window)(uint64_t ticket, uint32_t id, int32_t owner);
    void (*cancel)(uint64_t ticket);
} ATCameraDevice;
void andthen_capture_install(ATCameraDevice device);
void andthen_capture_frozen(uint64_t ticket, const void *const *images, size_t count,
                            bool declined, const char *error);
void andthen_capture_pixels(uint64_t ticket, const void *image, const char *error);

typedef struct { const uint8_t *data; size_t len; } ATPinBytes;
// The image and optional ICC bytes are borrowed for one synchronous ColorSync
// transform. The RGBA pixels are borrowed for the callback only.
typedef struct {
    void (*convert)(const void *, uint8_t, ATPinBytes, void *, void (*)(void *, uint32_t, uint32_t, size_t, ATPinBytes));
} ATPinDecoder;
void andthen_pin_decoder_bind(ATPinDecoder);

enum { AT_RECORDING_OK = 0, AT_RECORDING_MISSING, AT_RECORDING_AREA, AT_RECORDING_TARGET };
// A take owns its immutable target and stop/settlement acknowledgements.
// Retire on reset. Release only after the last delayed system callback.
typedef struct ATRecordingSession ATRecordingSession;
void andthen_recording_release(ATRecordingSession *);

// The native encoder retains only its own watch. The recording driver
// owns the output location, file witness, decoder checks and publication.
typedef struct ATMovieDestination ATMovieDestination;
void andthen_movie_unbind(ATMovieDestination *);
bool andthen_movie_vacant(const ATMovieDestination *);
void andthen_movie_started(const ATMovieDestination *);
void andthen_movie_ended(const ATMovieDestination *);

// The decoder lends the thumbnail only until this call returns.
// A zero scale denotes a non-numeric timestamp. All arrays and the block
// buffer reader are synchronous loans and are never retained by the probe.
typedef struct { int64_t value; int32_t scale; } ATMovieStamp;
typedef struct { ATMovieStamp start, end; } ATMovieSpan;
typedef struct { ATMovieSpan range; bool empty; } ATMovieEdit;
typedef struct { ATMovieSpan range; int32_t boundaryMS; bool valid, gap, decoded; } ATMovieTrack;
typedef struct { int64_t file, offset, length; size_t bytes, header; } ATMovieSample;
typedef bool (*ATMovieRead)(const void *, size_t offset, size_t count, uint8_t *destination);
// The frame generator consumes this plan synchronously. Only track evidence
// is returned with the final media report.
typedef struct { uint32_t width, height; double fallback; } ATMoviePoster;
typedef struct { ATMovieTrack track; ATMoviePoster poster; } ATMovieInspection;
ATMovieInspection andthen_movie_track(ATMovieSpan, bool enabled, bool playable, bool audio, const ATMovieEdit *, size_t count);
bool andthen_movie_boundary(ATMovieSample, const void *, ATMovieRead);
typedef struct {
    const void *cover;
    ATMovieSpan video;
    const ATMovieTrack *tracks;
    size_t count;
    bool loaded;
} ATReviewedMovie;
void andthen_recording_playable(const ATRecordingSession *, ATReviewedMovie);

// ScreenCaptureKit and decoder observations only. Keep the discriminants of
// recording::run::Signal. Rust alone drives setup, deadlines and registration.
enum {
    AT_RUN_CONSTRUCTED = 3, AT_RUN_STARTED = 4, AT_RUN_TARGET_LOST = 7,
    AT_RUN_STREAM_ENDED = 8, AT_RUN_STOP_FAILED = 9, AT_RUN_WRITER_FAILED = 10,
    AT_RUN_WRITER_FINISHED = 11, AT_RUN_PINS_READY = 15, AT_RUN_UNVERIFIED = 18
};

// Bound once per stream or preview still. Arrays are synchronous loans.
typedef struct ATMovieFeed ATMovieFeed;
typedef struct {
    ATRect source;
    uint32_t width, height, window;
    uint8_t kind;
    bool crop, compose, processOnly, cursor, system, mic;
} ATMovieSettings;
typedef struct {
    ATRect bounds;
    uint32_t window;
    int32_t owner;
    bool visible, matches, microphone;
} ATMovieObservation;
typedef struct { ATRect bounds; uint32_t width, height; uint8_t issue; } ATMovieFrame;
typedef struct { uint32_t id; int32_t owner; bool visible, normal; } ATMovieSurface;
typedef struct { const uint32_t *windows; size_t count; } ATMovieVisible;
typedef struct {
    const ATMovieSurface *windows;
    size_t count;
    size_t *selected; // count writable slots
    ATMovieVisible visible;
    bool canExclude;
} ATMovieLayers;
typedef struct { size_t count; uint8_t issue; bool changed; } ATMovieFilter;
enum { AT_MOVIE_MOVED = 4, AT_MOVIE_MICROPHONE, AT_MOVIE_PRIVACY };
void andthen_movie_feed_release(ATMovieFeed *);
ATMovieFrame andthen_movie_inspect(const ATMovieFeed *, ATMovieObservation, bool start, const ATRect *prior);
ATMovieFilter andthen_movie_filter(ATMovieFeed *, ATMovieLayers);
void andthen_recorder_observe(const ATRecordingSession *, const ATMovieFeed *, ATMovieObservation,
                              ATMovieVisible, bool poll, double seconds);
enum {
    AT_REC_PREPARE, AT_REC_CONSTRUCT,
    AT_REC_START, AT_REC_POLL, AT_REC_UPDATE_PINS, AT_REC_STOP, AT_REC_REVIEW,
    AT_REC_FRAME, AT_REC_WRITING
};
typedef struct {
    uint8_t action;
    uint32_t displayID; // CGDirectDisplayID, never an index in NSScreen.screens.
    // A non-null feed or output transfers once to the native device, even
    // on rejection. The UTF-8 path is borrowed only for this call.
    ATMovieSettings settings;
    ATMovieFeed *feed;
    const char *path;
    ATMovieDestination *output;
    uint64_t ticket;
} ATMovieRequest;
typedef struct {
    // On success the adapter owns a callback reference until SCK teardown.
    // The application independently owns and retires the foreground session.
    void *(*create)(ATRecordingSession *);
    void (*release)(void *);
    void (*perform)(void *, ATMovieRequest);
    bool hevc;
} ATMoviePorts;
void andthen_recorder_install(ATMoviePorts);
enum { AT_REC_OTHER, AT_REC_MIC, AT_REC_DECLINED };
void andthen_recorder_failure(const ATRecordingSession *, uint8_t reason, const char *message);
// device is the exact native owner of this lease, borrowed synchronously
// so even a late callback may be asked to stop only its own stream.
void andthen_recorder_event(const ATRecordingSession *, void *device, uint8_t signal, const char *error);
// The CGImage is borrowed until return. Rust owns any asynchronous encode.
void andthen_recorder_still(uint64_t ticket, const void *image, const char *error);
