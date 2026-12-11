// SPDX-License-Identifier: GPL-3.0-only
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>
#include <linux/videodev2.h>
#include <linux/vm_sockets.h>

// Matches WEBCAM_PORT in underlay-proto and the wire format in Webcam.swift.
enum {
    PORT = 1105, STOP = 0, FRAME = 1,
    WIDTH = 1280, HEIGHT = 720, LUMA = WIDTH * HEIGHT,
    CHROMA = LUMA / 4, FRAME_BYTES = LUMA + 2 * CHROMA,
};
static const char greeting[] = "ULCAM1\n";
static const char camera_name[] = "Underlay Camera";

// The v4l2loopback 0.15 control interface. The matching module ships with
// linux-underlay. Client usage reports streaming state, even for read().
struct loopback_config {
    int32_t output_nr, unused;
    char card_label[32];
    uint32_t min_width, max_width, min_height, max_height;
    int32_t max_buffers, max_openers, debug, announce_all_caps;
};
#define LOOPBACK_ADD _IOW('~', 1, struct loopback_config)
#define LOOPBACK_USAGE (V4L2_EVENT_PRIVATE_START + 0x08e00001)

static int camera_number(void)
{
    // Reuse the device if systemd restarted us while the module stayed loaded.
    DIR *dir = opendir("/sys/class/video4linux");
    if (dir != NULL) {
        struct dirent *entry;
        while ((entry = readdir(dir)) != NULL) {
            int number;
            char extra;
            if (sscanf(entry->d_name, "video%d%c", &number, &extra) != 1 || number < 0)
                continue;
            char path[80], name[64];
            snprintf(path, sizeof(path), "/sys/class/video4linux/video%d/name", number);
            FILE *file = fopen(path, "r");
            if (file == NULL)
                continue;
            bool read_name = fgets(name, sizeof(name), file) != NULL;
            fclose(file);
            if (read_name) {
                name[strcspn(name, "\n")] = '\0';
                if (strcmp(name, camera_name) == 0) {
                    closedir(dir);
                    return number;
                }
            }
        }
        closedir(dir);
    }
    int ctl = open("/dev/v4l2loopback", O_RDWR | O_CLOEXEC);
    if (ctl < 0)
        return -1;
    struct loopback_config cfg = {
        .output_nr = -1, .unused = -1, .card_label = "Underlay Camera",
        .min_width = WIDTH, .max_width = WIDTH,
        .min_height = HEIGHT, .max_height = HEIGHT,
        .announce_all_caps = 0,
    };
    int number = ioctl(ctl, LOOPBACK_ADD, &cfg);
    close(ctl);
    return number;
}

static int open_camera(int number)
{
    char path[32];
    snprintf(path, sizeof(path), "/dev/video%d", number);
    int fd = open(path, O_RDWR | O_CLOEXEC | O_NONBLOCK);
    // devtmpfs normally makes the node synchronously. Allow udev to catch up.
    for (int attempt = 0; fd < 0 && errno == ENOENT && attempt < 20; ++attempt) {
        usleep(25000);
        fd = open(path, O_RDWR | O_CLOEXEC | O_NONBLOCK);
    }
    if (fd < 0)
        return -1;

    struct v4l2_capability cap = {0};
    struct v4l2_format format = {
        .type = V4L2_BUF_TYPE_VIDEO_OUTPUT,
        .fmt.pix = {
            .width = WIDTH, .height = HEIGHT, .pixelformat = V4L2_PIX_FMT_YUV420,
            .field = V4L2_FIELD_NONE, .colorspace = V4L2_COLORSPACE_JPEG,
        },
    };
    struct v4l2_streamparm rate = {
        .type = V4L2_BUF_TYPE_VIDEO_OUTPUT,
        .parm.output.timeperframe = {1, 30},
    };
    struct v4l2_event_subscription sub = {
        .type = LOOPBACK_USAGE, .flags = V4L2_EVENT_SUB_FL_SEND_INITIAL,
    };
    if (ioctl(fd, VIDIOC_QUERYCAP, &cap) < 0 ||
        strcmp((const char *)cap.driver, "v4l2 loopback") != 0 ||
        ioctl(fd, VIDIOC_S_FMT, &format) < 0 ||
        format.fmt.pix.pixelformat != V4L2_PIX_FMT_YUV420 ||
        format.fmt.pix.sizeimage != FRAME_BYTES || format.fmt.pix.bytesperline != WIDTH ||
        ioctl(fd, VIDIOC_S_PARM, &rate) < 0 ||
        ioctl(fd, VIDIOC_SUBSCRIBE_EVENT, &sub) < 0) {
        close(fd);
        return -1;
    }
    return fd;
}

static void camera_changed(int number)
{
    // The device is registered before v4l2loopback switches to capture mode.
    // Ask udev to probe the new capabilities when the writer opens or closes.
    char path[80];
    snprintf(path, sizeof(path), "/sys/class/video4linux/video%d/uevent", number);
    int fd = open(path, O_WRONLY | O_CLOEXEC);
    if (fd >= 0) {
        (void)write(fd, "change\n", sizeof("change\n") - 1);
        close(fd);
    }
}

static bool read_all(int fd, void *dest, size_t remaining)
{
    uint8_t *next = dest;
    while (remaining > 0) {
        ssize_t size = recv(fd, next, remaining, 0);
        if (size < 0 && errno == EINTR)
            continue;
        if (size <= 0)
            return false;
        next += size;
        remaining -= (size_t)size;
    }
    return true;
}

static bool update_demand(int camera, bool *active)
{
    struct v4l2_event event;
    while (ioctl(camera, VIDIOC_DQEVENT, &event) == 0) {
        uint32_t readers;
        memcpy(&readers, event.u.data, sizeof(readers));
        *active = readers != 0;
    }
    // DQEVENT reports an empty queue as ENOENT on Linux. An empty queue
    // means the current demand is unchanged, including while idle.
    return errno == ENOENT || errno == EAGAIN;
}

static bool blank(int fd, uint8_t *frame)
{
    memset(frame, 0, LUMA);
    memset(frame + LUMA, 128, 2 * CHROMA);
    return write(fd, frame, FRAME_BYTES) == FRAME_BYTES;
}

static void stream(int link, int camera, int number, uint8_t *nv12, uint8_t *frame)
{
    bool active = false, requesting = false;
    if (!blank(camera, frame))
        return;
    camera_changed(number);
    for (;;) {
        if (!update_demand(camera, &active))
            break;
        if (!active) {
            if (requesting) {
                uint8_t stop = STOP;
                if (send(link, &stop, 1, MSG_NOSIGNAL) != 1 || !blank(camera, frame))
                    break;
                requesting = false;
            }
            struct pollfd fds[] = {{camera, POLLPRI, 0}, {link, POLLIN, 0}};
            int ready = poll(fds, 2, -1);
            if (ready < 0 && errno == EINTR)
                continue;
            if (ready < 0 || fds[1].revents || !(fds[0].revents & POLLPRI))
                break;
            continue;
        }
        requesting = true;
        uint8_t request = FRAME;
        if (send(link, &request, 1, MSG_NOSIGNAL) != 1 || !read_all(link, nv12, FRAME_BYTES))
            break;
        if (!update_demand(camera, &active))
            break;
        if (!active)
            continue;
        memcpy(frame, nv12, LUMA);
        for (size_t i = 0; i < CHROMA; ++i) {
            frame[LUMA + i] = nv12[LUMA + 2 * i];
            frame[LUMA + CHROMA + i] = nv12[LUMA + 2 * i + 1];
        }
        if (write(camera, frame, FRAME_BYTES) != FRAME_BYTES)
            break;
    }
    blank(camera, frame);
}

int main(void)
{
    int server = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
    struct sockaddr_vm addr = {.svm_family = AF_VSOCK, .svm_cid = VMADDR_CID_ANY, .svm_port = PORT};
    if (server < 0 || bind(server, (struct sockaddr *)&addr, sizeof(addr)) < 0 || listen(server, 1) < 0) {
        perror("webcam vsock");
        return 1;
    }
    uint8_t *nv12 = malloc(FRAME_BYTES), *frame = malloc(FRAME_BYTES);
    if (nv12 == NULL || frame == NULL) {
        perror("webcam buffers");
        return 1;
    }
    for (;;) {
        struct sockaddr_vm peer = {0};
        socklen_t len = sizeof(peer);
        int link = accept4(server, (struct sockaddr *)&peer, &len, SOCK_CLOEXEC);
        if (link < 0 && errno == EINTR)
            continue;
        if (link < 0) {
            perror("webcam accept");
            return 1;
        }
        const struct timeval timeout = {.tv_sec = 3};
        char hello[sizeof(greeting) - 1];
        if (len == sizeof(peer) && peer.svm_family == AF_VSOCK && peer.svm_cid == VMADDR_CID_HOST &&
            setsockopt(link, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof(timeout)) == 0 &&
            setsockopt(link, SOL_SOCKET, SO_SNDTIMEO, &timeout, sizeof(timeout)) == 0 &&
            read_all(link, hello, sizeof(hello)) && memcmp(hello, greeting, sizeof(hello)) == 0) {
            int number = camera_number();
            int camera = number >= 0 ? open_camera(number) : -1;
            if (camera >= 0) {
                stream(link, camera, number, nv12, frame);
                close(camera);
                camera_changed(number);
            } else {
                fputs("Could not prepare the Underlay Camera loopback device\n", stderr);
            }
        }
        close(link);
    }
}
