/*
 * ps5-inputd: minimal FreeBSD/PS5 libc shim for ps5-inputd (no_std Rust).
 *
 * Wraps platform-dependent C headers (sockets, poll, ioctl, dirent, signal,
 * sysctl, arc4random_buf) so the Rust core stays 100% ABI-safe across
 * x86_64-sie-ps5 without duplicating FreeBSD struct layouts.
 *
 * SPDX-License-Identifier: GPL-3.0-only
 */

#include <arpa/inet.h>
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/sysctl.h>
#include <sys/types.h>
#include <sys/user.h>
#include <unistd.h>

static volatile sig_atomic_t g_stop_requested = 0;

static void on_term_signal(int sig) {
    (void)sig;
    g_stop_requested = 1;
}

void ps5_shim_install_signals(void) {
    signal(SIGPIPE, SIG_IGN);
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = on_term_signal;
    sigaction(SIGTERM, &sa, NULL);
    sigaction(SIGINT, &sa, NULL);
}

int ps5_shim_stop_requested(void) {
    return g_stop_requested != 0 ? 1 : 0;
}

int ps5_shim_open_ro(const char *path) {
    int fd = open(path, O_RDONLY);
    return fd < 0 ? -errno : fd;
}

int ps5_shim_ioctl(int fd, unsigned long req, void *arg) {
    if (ioctl(fd, req, arg) < 0) {
        return -errno;
    }
    return 0;
}

int ps5_shim_file_exists(const char *path) {
    struct stat st;
    return stat(path, &st) == 0 ? 1 : 0;
}

void ps5_shim_random_bytes(uint8_t *buf, size_t len) {
    arc4random_buf(buf, len);
}

int ps5_shim_tcp_listen(uint16_t port) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) {
        return -errno;
    }
    int one = 1;
    (void)setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));

    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons(port);
    addr.sin_addr.s_addr = htonl(INADDR_ANY);

    if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0) {
        int err = errno;
        close(fd);
        return -err;
    }
    if (listen(fd, 16) < 0) {
        int err = errno;
        close(fd);
        return -err;
    }
    return fd;
}

/* Returns >0 if readable, 0 on timeout, <0 on error/EINTR. */
int ps5_shim_poll_read(int fd, int timeout_ms) {
    struct pollfd pfd;
    pfd.fd = fd;
    pfd.events = POLLIN;
    pfd.revents = 0;
    int rc = poll(&pfd, 1, timeout_ms);
    if (rc < 0) {
        return -errno;
    }
    return rc;
}

int ps5_shim_accept(int listen_fd) {
    int cfd = accept(listen_fd, NULL, NULL);
    if (cfd < 0) {
        return -errno;
    }
    int one = 1;
    (void)setsockopt(cfd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));
    return cfd;
}

int ps5_shim_send_all(int fd, const uint8_t *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        ssize_t n = send(fd, buf + sent, len - sent, 0);
        if (n < 0) {
            if (errno == EINTR) {
                continue;
            }
            return -errno;
        }
        if (n == 0) {
            return -EPIPE;
        }
        sent += (size_t)n;
    }
    return 0;
}

/* Read exact `len` bytes with per-chunk poll timeout. Returns 0 on success, <0 on error/EOF/timeout. */
int ps5_shim_recv_exact(int fd, uint8_t *buf, size_t len, int timeout_ms) {
    size_t got = 0;
    while (got < len) {
        int prc = ps5_shim_poll_read(fd, timeout_ms);
        if (prc == 0) {
            return -ETIMEDOUT;
        }
        if (prc < 0) {
            if (prc == -EINTR) {
                continue;
            }
            return prc;
        }
        ssize_t n = recv(fd, buf + got, len - got, 0);
        if (n < 0) {
            if (errno == EINTR) {
                continue;
            }
            return -errno;
        }
        if (n == 0) {
            return -ECONNRESET;
        }
        got += (size_t)n;
    }
    return 0;
}

/* Read one byte with poll timeout. Returns 1 on byte, 0 on EOF/timeout, <0 on error. */
int ps5_shim_recv_byte(int fd, uint8_t *out, int timeout_ms) {
    int prc = ps5_shim_poll_read(fd, timeout_ms);
    if (prc <= 0) {
        return prc;
    }
    ssize_t n = recv(fd, out, 1, 0);
    if (n < 0) {
        return -errno;
    }
    if (n == 0) {
        return -ECONNRESET;
    }
    return 1;
}

/* Scan /user/home for the first hex user directory (e.g. "10000000"). */
uint32_t ps5_shim_default_user_id(void) {
    DIR *dir = opendir("/user/home");
    if (!dir) {
        return 0;
    }
    uint32_t found = 0;
    struct dirent *ent;
    while ((ent = readdir(dir)) != NULL) {
        const char *name = ent->d_name;
        if (!name[0] || name[0] == '.') {
            continue;
        }
        size_t len = strlen(name);
        if (len == 0 || len > 8) {
            continue;
        }
        int all_hex = 1;
        for (size_t i = 0; i < len; i++) {
            if (!isxdigit((unsigned char)name[i])) {
                all_hex = 0;
                break;
            }
        }
        if (!all_hex) {
            continue;
        }
        unsigned long val = strtoul(name, NULL, 16);
        if (val != 0 && val <= 0xFFFFFFFFUL) {
            found = (uint32_t)val;
            break;
        }
    }
    closedir(dir);
    return found;
}

/* Format OS/FW string into out_buf, returning written byte count. */
size_t ps5_shim_fw_string(char *out_buf, size_t out_cap) {
    if (out_cap == 0) {
        return 0;
    }
    char rel[64];
    size_t rel_len = sizeof(rel) - 1;
    memset(rel, 0, sizeof(rel));
    if (sysctlbyname("kern.sdk_version", rel, &rel_len, NULL, 0) == 0 && rel_len >= 4) {
        uint32_t ver = 0;
        memcpy(&ver, rel, 4);
        unsigned major = (ver >> 24) & 0xFF;
        unsigned minor = (ver >> 16) & 0xFF;
        int n = snprintf(out_buf, out_cap, "FW%02x.%02x", major, minor);
        return n > 0 ? (size_t)n : 0;
    }
    rel_len = sizeof(rel) - 1;
    if (sysctlbyname("kern.osrelease", rel, &rel_len, NULL, 0) == 0 && rel[0] != '\0') {
        rel[sizeof(rel) - 1] = '\0';
        int n = snprintf(out_buf, out_cap, "%s", rel);
        return n > 0 ? (size_t)n : 0;
    }
    int n = snprintf(out_buf, out_cap, "PS5");
    return n > 0 ? (size_t)n : 0;
}

/* Gracefully stop any earlier instance of ps5-inputd so reloading is seamless. */
void ps5_shim_replace_previous(void) {
    pid_t self_pid = getpid();
    int mib[3] = {CTL_KERN, KERN_PROC, KERN_PROC_PROC};
    size_t sz = 0;
    if (sysctl(mib, 3, NULL, &sz, NULL, 0) != 0 || sz == 0) {
        return;
    }
    uint8_t *buf = (uint8_t *)malloc(sz);
    if (!buf) {
        return;
    }
    if (sysctl(mib, 3, buf, &sz, NULL, 0) != 0) {
        free(buf);
        return;
    }
    int signalled = 0;
    size_t off = 0;
    while (off + sizeof(struct kinfo_proc) <= sz) {
        struct kinfo_proc *kp = (struct kinfo_proc *)(buf + off);
        if (kp->ki_structsize <= 0) {
            break;
        }
        if (kp->ki_pid > 1 && kp->ki_pid != self_pid) {
            if (strncmp(kp->ki_comm, "ps5-inputd", 10) == 0) {
                (void)kill(kp->ki_pid, SIGTERM);
                signalled = 1;
            }
        }
        off += (size_t)kp->ki_structsize;
    }
    free(buf);
    if (signalled) {
        usleep(300000);
    }
}
