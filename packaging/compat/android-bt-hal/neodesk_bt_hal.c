// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
//
// Native NeoDesk Android 13 HIDL Bluetooth 1.1 HAL (`android.hardware.bluetooth@1.1-service.neodesk`).
//
// Compiled as a standalone static ELF binary so it runs natively inside Waydroid's Android 13
// container with zero Bionic/NDK toolchain dependency. Speaks Android's Linux `/dev/hwbinder`
// scatter-gather HIDL protocol (`android.hardware.bluetooth@1.1::IBluetoothHci` & `@1.0`) and
// bridges HCI Command / Event / ACL packets over a framed H4 Unix domain socket to the host
// user daemon `neodesk-ble-bridge.service` (`/data/neodesk-ble/hci.sock`), keeping host
// `bluetoothd` and user Bluetooth audio headsets 100% undisturbed.

#define _GNU_SOURCE

#include <errno.h>
#include <fcntl.h>
#include <linux/android/binder.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#define HWBINDER_DEV "/dev/hwbinder"
#define HWBINDER_MMAP_SIZE (1024U * 1024U)
#define DEFAULT_HCI_SOCK "/data/neodesk-ble/hci.sock"

#define DESC_SM_1_0 "android.hidl.manager@1.0::IServiceManager"
#define DESC_SM_1_2 "android.hidl.manager@1.2::IServiceManager"
#define DESC_IBASE "android.hidl.base@1.0::IBase"
#define DESC_BT_1_0 "android.hardware.bluetooth@1.0::IBluetoothHci"
#define DESC_BT_1_1 "android.hardware.bluetooth@1.1::IBluetoothHci"
#define DESC_CB_1_0 "android.hardware.bluetooth@1.0::IBluetoothHciCallbacks"

// IServiceManager transaction codes (verified against Android 13 libhidlbase.so)
#define TX_SM_ADD 0x02U
#define TX_SM_ADD_WITH_CHAIN 0x0cU

// IBase transaction codes (verified against Android 13 libhidlbase.so)
#define TX_IBASE_INTERFACE_CHAIN 0x0f43484eU
#define TX_IBASE_DEBUG 0x0f444247U
#define TX_IBASE_INTERFACE_DESCRIPTOR 0x0f445343U
#define TX_IBASE_GET_HASH_CHAIN 0x0f485348U
#define TX_IBASE_SET_HAL_INSTRUMENTATION 0x0f494e54U
#define TX_IBASE_PING 0x0f504e47U
#define TX_IBASE_GET_DEBUG_INFO 0x0f524546U
#define TX_IBASE_NOTIFY_SYSPROPS_CHANGED 0x0f535953U

// IBluetoothHci@1.0 & @1.1 transaction codes (verified against Android 13 bt10.so / bt11.so)
#define TX_BT_INITIALIZE 0x01U
#define TX_BT_SEND_HCI_CMD 0x02U
#define TX_BT_SEND_ACL 0x03U
#define TX_BT_SEND_SCO 0x04U
#define TX_BT_CLOSE 0x05U
#define TX_BT_INITIALIZE_1_1 0x06U
#define TX_BT_SEND_ISO 0x07U

// IBluetoothHciCallbacks@1.0 transaction codes (verified against Android 13 bt10.so)
#define TX_CB_INIT_COMPLETE 0x01U
#define TX_CB_HCI_EVENT 0x02U
#define TX_CB_ACL_DATA 0x03U

// Local binder object identity tokens
#define LOCAL_BT_OBJ_PTR ((binder_uintptr_t)0x4e44425400000001ULL)
#define LOCAL_BT_OBJ_COOKIE ((binder_uintptr_t)0x4e44425400000002ULL)

// Exact HIDL SHA-256 hashes extracted from Waydroid Android 13 android.hardware.bluetooth@1.1.so
static const uint8_t BT_HASH_CHAIN[3][32] = {
    // android.hardware.bluetooth@1.1::IBluetoothHci
    {0x36, 0x2f, 0xd1, 0xc2, 0x16, 0x41, 0xc2, 0x22, 0x4f, 0x3b, 0x80, 0xc3, 0x0d, 0x97, 0x97, 0xb9,
     0x88, 0xfa, 0x3f, 0x34, 0x42, 0x43, 0xd5, 0x31, 0xba, 0x73, 0xc5, 0x53, 0x77, 0x9a, 0x57, 0x63},
    // android.hardware.bluetooth@1.0::IBluetoothHci
    {0x34, 0x7c, 0xe7, 0x46, 0x81, 0x56, 0x07, 0x56, 0x7f, 0x5f, 0x3b, 0x53, 0xe4, 0x80, 0x09, 0x98,
     0xca, 0x5a, 0xb9, 0x35, 0x51, 0x41, 0xf0, 0x88, 0x0f, 0xc0, 0xcf, 0x0c, 0x1f, 0xc5, 0xc3, 0x55},
    // android.hidl.base@1.0::IBase
    {0xec, 0x7f, 0xd7, 0x9e, 0xd0, 0x2d, 0xfa, 0x85, 0xbc, 0x49, 0x94, 0x26, 0xad, 0xae, 0x3e, 0xbe,
     0x23, 0xef, 0x05, 0x24, 0xf3, 0xcd, 0x69, 0x57, 0x13, 0x93, 0x24, 0xb8, 0x3b, 0x18, 0xca, 0x4c},
};

struct hidl_vec_wire {
    uint64_t buffer;
    uint32_t size;
    uint32_t owns_buffer;
};

struct hidl_string_wire {
    uint64_t buffer;
    uint32_t size;
    uint32_t owns_buffer;
};

struct hidl_debug_info_wire {
    int32_t pid;
    uint32_t pad0;
    uint64_t ptr;
    int32_t arch;
    uint32_t pad1;
};

#define PARCEL_DATA_CAP 16384U
#define PARCEL_OBJ_CAP 128U

struct parcel_builder {
    uint8_t data[PARCEL_DATA_CAP];
    size_t data_size;
    binder_size_t offsets[PARCEL_OBJ_CAP];
    size_t obj_count;
    binder_size_t buffers_size;
    bool overflow;
};

static inline size_t align4(size_t n) { return (n + 3U) & ~3U; }
static inline binder_size_t align8(size_t n) { return (binder_size_t)((n + 7U) & ~7U); }

static void parcel_init(struct parcel_builder *p) {
    memset(p, 0, sizeof(*p));
}

static void parcel_write_raw(struct parcel_builder *p, const void *src, size_t len) {
    size_t padded = align4(len);
    if (p->overflow || p->data_size + padded > PARCEL_DATA_CAP) {
        p->overflow = true;
        return;
    }
    memcpy(p->data + p->data_size, src, len);
    if (padded > len) {
        memset(p->data + p->data_size + len, 0, padded - len);
    }
    p->data_size += padded;
}

static void parcel_write_i32(struct parcel_builder *p, int32_t v) {
    parcel_write_raw(p, &v, sizeof(v));
}

static void parcel_write_cstr(struct parcel_builder *p, const char *s) {
    parcel_write_raw(p, s, strlen(s) + 1U);
}

static void parcel_write_local_binder(struct parcel_builder *p, binder_uintptr_t ptr, binder_uintptr_t cookie) {
    if (p->overflow || p->obj_count >= PARCEL_OBJ_CAP || p->data_size + sizeof(struct flat_binder_object) > PARCEL_DATA_CAP) {
        p->overflow = true;
        return;
    }
    struct flat_binder_object obj;
    memset(&obj, 0, sizeof(obj));
    obj.hdr.type = BINDER_TYPE_BINDER;
    obj.flags = 0x7fU | FLAT_BINDER_FLAG_ACCEPTS_FDS;
    obj.binder = ptr;
    obj.cookie = cookie;
    p->offsets[p->obj_count++] = (binder_size_t)p->data_size;
    memcpy(p->data + p->data_size, &obj, sizeof(obj));
    p->data_size += sizeof(obj);
}

static size_t parcel_write_buffer_obj(
    struct parcel_builder *p,
    const void *buf,
    size_t len,
    bool has_parent,
    size_t parent_idx,
    size_t parent_offset) {
    if (p->overflow || p->obj_count >= PARCEL_OBJ_CAP || p->data_size + sizeof(struct binder_buffer_object) > PARCEL_DATA_CAP) {
        p->overflow = true;
        return 0;
    }
    struct binder_buffer_object obj;
    memset(&obj, 0, sizeof(obj));
    obj.hdr.type = BINDER_TYPE_PTR;
    obj.flags = has_parent ? BINDER_BUFFER_FLAG_HAS_PARENT : 0U;
    obj.buffer = (binder_uintptr_t)buf;
    obj.length = (binder_size_t)len;
    obj.parent = has_parent ? (binder_size_t)parent_idx : 0U;
    obj.parent_offset = has_parent ? (binder_size_t)parent_offset : 0U;
    size_t idx = p->obj_count++;
    p->offsets[idx] = (binder_size_t)p->data_size;
    memcpy(p->data + p->data_size, &obj, sizeof(obj));
    p->data_size += sizeof(obj);
    p->buffers_size += align8(len);
    return idx;
}

static void parcel_write_hidl_string(struct parcel_builder *p, struct hidl_string_wire *wire, const char *s) {
    size_t slen = strlen(s);
    wire->buffer = 0;
    wire->size = (uint32_t)slen;
    wire->owns_buffer = 0;
    size_t parent = parcel_write_buffer_obj(p, wire, sizeof(*wire), false, 0, 0);
    (void)parcel_write_buffer_obj(p, s, slen + 1U, true, parent, 0);
}

static void parcel_write_hidl_vec_u8(struct parcel_builder *p, struct hidl_vec_wire *wire, const uint8_t *buf, size_t len) {
    static const uint8_t empty_byte = 0;
    wire->buffer = 0;
    wire->size = (uint32_t)len;
    wire->owns_buffer = 1;
    size_t parent = parcel_write_buffer_obj(p, wire, sizeof(*wire), false, 0, 0);
    (void)parcel_write_buffer_obj(p, len > 0 ? buf : &empty_byte, len, true, parent, 0);
}

static void parcel_write_hidl_string_vec(
    struct parcel_builder *p,
    struct hidl_vec_wire *vec_wire,
    struct hidl_string_wire *items,
    const char *const *strs,
    size_t count) {
    vec_wire->buffer = 0;
    vec_wire->size = (uint32_t)count;
    vec_wire->owns_buffer = 1;
    for (size_t i = 0; i < count; i++) {
        items[i].buffer = 0;
        items[i].size = (uint32_t)strlen(strs[i]);
        items[i].owns_buffer = 0;
    }
    size_t vec_idx = parcel_write_buffer_obj(p, vec_wire, sizeof(*vec_wire), false, 0, 0);
    size_t arr_idx = parcel_write_buffer_obj(p, items, count * sizeof(*items), true, vec_idx, 0);
    for (size_t i = 0; i < count; i++) {
        (void)parcel_write_buffer_obj(p, strs[i], strlen(strs[i]) + 1U, true, arr_idx, i * sizeof(*items));
    }
}

// Global HAL state
static int g_binder_fd = -1;
static void *g_binder_map = MAP_FAILED;
static const char *g_sock_path = DEFAULT_HCI_SOCK;

static pthread_mutex_t g_state_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_mutex_t g_sock_write_mu = PTHREAD_MUTEX_INITIALIZER;
static bool g_has_cb = false;
static uint32_t g_cb_handle = 0;
static int g_hci_sock = -1;
static bool g_reader_running = false;
static pthread_t g_reader_thread;
static uint64_t g_session_gen = 0;

static void binder_write_cmd(const void *buf, size_t len) {
    struct binder_write_read bwr;
    memset(&bwr, 0, sizeof(bwr));
    bwr.write_buffer = (binder_uintptr_t)buf;
    bwr.write_size = (binder_size_t)len;
    (void)ioctl(g_binder_fd, BINDER_WRITE_READ, &bwr);
}

static void binder_free_buffer(binder_uintptr_t ptr) {
    struct {
        uint32_t cmd;
        binder_uintptr_t ptr;
    } __attribute__((packed)) msg;
    msg.cmd = BC_FREE_BUFFER;
    msg.ptr = ptr;
    binder_write_cmd(&msg, sizeof(msg));
}

static void binder_acquire_handle(uint32_t handle) {
    struct {
        uint32_t cmd1;
        uint32_t h1;
        uint32_t cmd2;
        uint32_t h2;
    } __attribute__((packed)) msg;
    msg.cmd1 = BC_INCREFS;
    msg.h1 = handle;
    msg.cmd2 = BC_ACQUIRE;
    msg.h2 = handle;
    binder_write_cmd(&msg, sizeof(msg));
}

static void binder_release_handle(uint32_t handle) {
    struct {
        uint32_t cmd1;
        uint32_t h1;
        uint32_t cmd2;
        uint32_t h2;
    } __attribute__((packed)) msg;
    msg.cmd1 = BC_RELEASE;
    msg.h1 = handle;
    msg.cmd2 = BC_DECREFS;
    msg.h2 = handle;
    binder_write_cmd(&msg, sizeof(msg));
}

static void binder_send_reply(const struct parcel_builder *p) {
    struct {
        uint32_t cmd;
        struct binder_transaction_data_sg tr_sg;
    } __attribute__((packed)) msg;
    memset(&msg, 0, sizeof(msg));
    msg.cmd = BC_REPLY_SG;
    msg.tr_sg.transaction_data.data_size = (binder_size_t)p->data_size;
    msg.tr_sg.transaction_data.offsets_size = (binder_size_t)(p->obj_count * sizeof(binder_size_t));
    msg.tr_sg.transaction_data.data.ptr.buffer = (binder_uintptr_t)p->data;
    msg.tr_sg.transaction_data.data.ptr.offsets = (binder_uintptr_t)p->offsets;
    msg.tr_sg.buffers_size = p->buffers_size;
    binder_write_cmd(&msg, sizeof(msg));
}

// Forward declaration for nested transactions arriving while waiting for a synchronous reply.
static void handle_incoming_transaction(const struct binder_transaction_data *tr);

static int binder_transact_sync(uint32_t target_handle, uint32_t code, const struct parcel_builder *req, int32_t *out_status) {
    struct {
        uint32_t cmd;
        struct binder_transaction_data_sg tr_sg;
    } __attribute__((packed)) msg;
    memset(&msg, 0, sizeof(msg));
    msg.cmd = BC_TRANSACTION_SG;
    msg.tr_sg.transaction_data.target.handle = target_handle;
    msg.tr_sg.transaction_data.code = code;
    msg.tr_sg.transaction_data.flags = TF_ACCEPT_FDS;
    msg.tr_sg.transaction_data.data_size = (binder_size_t)req->data_size;
    msg.tr_sg.transaction_data.offsets_size = (binder_size_t)(req->obj_count * sizeof(binder_size_t));
    msg.tr_sg.transaction_data.data.ptr.buffer = (binder_uintptr_t)req->data;
    msg.tr_sg.transaction_data.data.ptr.offsets = (binder_uintptr_t)req->offsets;
    msg.tr_sg.buffers_size = req->buffers_size;

    uint8_t rbuf[4096];
    struct binder_write_read bwr;
    memset(&bwr, 0, sizeof(bwr));
    bwr.write_buffer = (binder_uintptr_t)&msg;
    bwr.write_size = sizeof(msg);
    bwr.read_buffer = (binder_uintptr_t)rbuf;
    bwr.read_size = sizeof(rbuf);

    for (;;) {
        if (ioctl(g_binder_fd, BINDER_WRITE_READ, &bwr) < 0) {
            if (errno == EINTR) {
                continue;
            }
            return -1;
        }
        bwr.write_size = 0;
        bwr.write_consumed = 0;

        size_t pos = 0;
        while (pos + sizeof(uint32_t) <= (size_t)bwr.read_consumed) {
            uint32_t cmd = 0;
            memcpy(&cmd, rbuf + pos, sizeof(cmd));
            pos += sizeof(cmd);
            switch (cmd) {
                case BR_NOOP:
                case BR_TRANSACTION_COMPLETE:
                    break;
                case BR_INCREFS:
                case BR_ACQUIRE:
                case BR_RELEASE:
                case BR_DECREFS: {
                    struct binder_ptr_cookie pc;
                    if (pos + sizeof(pc) > (size_t)bwr.read_consumed) return -1;
                    memcpy(&pc, rbuf + pos, sizeof(pc));
                    pos += sizeof(pc);
                    if (cmd == BR_INCREFS || cmd == BR_ACQUIRE) {
                        struct {
                            uint32_t ack;
                            struct binder_ptr_cookie pc;
                        } __attribute__((packed)) done = {
                            .ack = (cmd == BR_INCREFS) ? BC_INCREFS_DONE : BC_ACQUIRE_DONE,
                            .pc = pc,
                        };
                        binder_write_cmd(&done, sizeof(done));
                    }
                    break;
                }
                case BR_TRANSACTION: {
                    struct binder_transaction_data tr;
                    if (pos + sizeof(tr) > (size_t)bwr.read_consumed) return -1;
                    memcpy(&tr, rbuf + pos, sizeof(tr));
                    pos += sizeof(tr);
                    handle_incoming_transaction(&tr);
                    binder_free_buffer(tr.data.ptr.buffer);
                    break;
                }
                case BR_REPLY: {
                    struct binder_transaction_data tr;
                    if (pos + sizeof(tr) > (size_t)bwr.read_consumed) return -1;
                    memcpy(&tr, rbuf + pos, sizeof(tr));
                    pos += sizeof(tr);
                    int32_t st = 0;
                    if (tr.data_size >= sizeof(int32_t) && tr.data.ptr.buffer != 0) {
                        memcpy(&st, (const void *)(uintptr_t)tr.data.ptr.buffer, sizeof(st));
                    }
                    if (out_status) {
                        *out_status = st;
                    }
                    binder_free_buffer(tr.data.ptr.buffer);
                    return 0;
                }
                case BR_DEAD_BINDER:
                case BR_CLEAR_DEATH_NOTIFICATION_DONE: {
                    binder_uintptr_t cookie = 0;
                    if (pos + sizeof(cookie) > (size_t)bwr.read_consumed) return -1;
                    memcpy(&cookie, rbuf + pos, sizeof(cookie));
                    pos += sizeof(cookie);
                    if (cmd == BR_DEAD_BINDER) {
                        struct {
                            uint32_t ack;
                            binder_uintptr_t cookie;
                        } __attribute__((packed)) done = {BC_DEAD_BINDER_DONE, cookie};
                        binder_write_cmd(&done, sizeof(done));
                    }
                    break;
                }
                case BR_ERROR: {
                    if (pos + sizeof(int32_t) <= (size_t)bwr.read_consumed) pos += sizeof(int32_t);
                    return -1;
                }
                case BR_DEAD_REPLY:
                case BR_FAILED_REPLY:
                    return -1;
                case BR_SPAWN_LOOPER:
                    break;
                default:
                    break;
            }
        }
        bwr.read_consumed = 0;
    }
}

static bool write_all_fd(int fd, const uint8_t *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        ssize_t n = write(fd, buf + sent, len - sent);
        if (n < 0) {
            if (errno == EINTR) continue;
            return false;
        }
        if (n == 0) return false;
        sent += (size_t)n;
    }
    return true;
}

static bool read_exact_fd(int fd, uint8_t *buf, size_t len) {
    size_t got = 0;
    while (got < len) {
        ssize_t n = read(fd, buf + got, len - got);
        if (n < 0) {
            if (errno == EINTR) continue;
            return false;
        }
        if (n == 0) return false;
        got += (size_t)n;
    }
    return true;
}

static void send_cb_init_complete(uint32_t handle, int32_t bt_status) {
    struct parcel_builder req;
    parcel_init(&req);
    parcel_write_cstr(&req, DESC_CB_1_0);
    parcel_write_i32(&req, bt_status);
    int32_t st = 0;
    (void)binder_transact_sync(handle, TX_CB_INIT_COMPLETE, &req, &st);
}

static void send_cb_packet(uint32_t handle, uint32_t tx_code, const uint8_t *payload, size_t len) {
    struct parcel_builder req;
    struct hidl_vec_wire vec;
    parcel_init(&req);
    parcel_write_cstr(&req, DESC_CB_1_0);
    parcel_write_hidl_vec_u8(&req, &vec, payload, len);
    int32_t st = 0;
    (void)binder_transact_sync(handle, tx_code, &req, &st);
}

static int connect_hci_bridge_socket(void) {
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof(addr));
    addr.sun_family = AF_UNIX;
    size_t sock_len = strlen(g_sock_path);
    if (sock_len >= sizeof(addr.sun_path)) {
        return -1;
    }
    memcpy(addr.sun_path, g_sock_path, sock_len + 1);

    for (int attempt = 0; attempt < 50; attempt++) {
        int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
        if (fd < 0) return -1;
        if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) == 0) {
            return fd;
        }
        close(fd);
        usleep(100000);  // 100 ms retry up to 5 s
    }
    return -1;
}

struct reader_args {
    uint64_t gen;
    uint32_t cb_handle;
};

static void *hci_reader_main(void *arg) {
    struct reader_args *ra = (struct reader_args *)arg;
    uint64_t my_gen = ra->gen;
    uint32_t cb = ra->cb_handle;
    free(ra);

    int fd = connect_hci_bridge_socket();
    if (fd < 0) {
        fprintf(stderr, "neodesk-bt-hal: failed to connect to %s: %s\n", g_sock_path, strerror(errno));
        send_cb_init_complete(cb, 2 /* INITIALIZATION_ERROR */);
        return NULL;
    }

    pthread_mutex_lock(&g_state_mu);
    if (g_session_gen != my_gen) {
        pthread_mutex_unlock(&g_state_mu);
        close(fd);
        return NULL;
    }
    g_hci_sock = fd;
    pthread_mutex_unlock(&g_state_mu);

    fprintf(stderr, "neodesk-bt-hal: connected to host BLE HCI bridge at %s\n", g_sock_path);
    send_cb_init_complete(cb, 0 /* SUCCESS */);

    uint8_t pkt_buf[4096];
    for (;;) {
        uint8_t h4_type = 0;
        if (!read_exact_fd(fd, &h4_type, 1)) {
            break;
        }
        if (h4_type == 0x04U) {  // HCI Event: [code, plen, params...]
            if (!read_exact_fd(fd, pkt_buf, 2)) break;
            size_t plen = pkt_buf[1];
            if (2U + plen > sizeof(pkt_buf) || !read_exact_fd(fd, pkt_buf + 2, plen)) break;
            send_cb_packet(cb, TX_CB_HCI_EVENT, pkt_buf, 2U + plen);
        } else if (h4_type == 0x02U) {  // HCI ACL: [h_lo, h_hi, len_lo, len_hi, data...]
            if (!read_exact_fd(fd, pkt_buf, 4)) break;
            size_t dlen = (size_t)pkt_buf[2] | ((size_t)pkt_buf[3] << 8U);
            if (4U + dlen > sizeof(pkt_buf) || !read_exact_fd(fd, pkt_buf + 4, dlen)) break;
            send_cb_packet(cb, TX_CB_ACL_DATA, pkt_buf, 4U + dlen);
        } else {
            // Unexpected H4 indicator; resync by closing session cleanly.
            break;
        }
    }

    pthread_mutex_lock(&g_state_mu);
    if (g_hci_sock == fd) {
        g_hci_sock = -1;
    }
    pthread_mutex_unlock(&g_state_mu);
    close(fd);
    return NULL;
}

static void close_active_session(void) {
    pthread_t old_thread;
    bool had_thread = false;
    int old_fd = -1;
    bool had_cb = false;
    uint32_t old_cb = 0;

    pthread_mutex_lock(&g_state_mu);
    g_session_gen++;
    if (g_hci_sock >= 0) {
        old_fd = g_hci_sock;
        g_hci_sock = -1;
    }
    if (g_reader_running) {
        old_thread = g_reader_thread;
        g_reader_running = false;
        had_thread = true;
    }
    if (g_has_cb) {
        old_cb = g_cb_handle;
        g_has_cb = false;
        had_cb = true;
    }
    pthread_mutex_unlock(&g_state_mu);

    if (old_fd >= 0) {
        shutdown(old_fd, SHUT_RDWR);
    }
    if (had_thread) {
        pthread_join(old_thread, NULL);
    }
    if (had_cb) {
        binder_release_handle(old_cb);
    }
}

static bool extract_first_handle(const struct binder_transaction_data *tr, uint32_t *out_handle) {
    size_t obj_count = (size_t)tr->offsets_size / sizeof(binder_size_t);
    const binder_size_t *offs = (const binder_size_t *)(uintptr_t)tr->data.ptr.offsets;
    const uint8_t *base = (const uint8_t *)(uintptr_t)tr->data.ptr.buffer;
    for (size_t i = 0; i < obj_count; i++) {
        if (offs[i] + sizeof(struct flat_binder_object) > tr->data_size) continue;
        const struct flat_binder_object *fbo = (const struct flat_binder_object *)(base + offs[i]);
        if (fbo->hdr.type == BINDER_TYPE_HANDLE) {
            *out_handle = fbo->handle;
            return true;
        }
    }
    return false;
}

static bool extract_hidl_vec_u8(const struct binder_transaction_data *tr, const uint8_t **out_ptr, size_t *out_len) {
    size_t obj_count = (size_t)tr->offsets_size / sizeof(binder_size_t);
    const binder_size_t *offs = (const binder_size_t *)(uintptr_t)tr->data.ptr.offsets;
    const uint8_t *base = (const uint8_t *)(uintptr_t)tr->data.ptr.buffer;

    // Second BINDER_TYPE_PTR object (with HAS_PARENT) holds the raw byte slice.
    for (size_t i = 0; i < obj_count; i++) {
        if (offs[i] + sizeof(struct binder_buffer_object) > tr->data_size) continue;
        const struct binder_buffer_object *bbo = (const struct binder_buffer_object *)(base + offs[i]);
        if (bbo->hdr.type == BINDER_TYPE_PTR && (bbo->flags & BINDER_BUFFER_FLAG_HAS_PARENT) != 0U) {
            *out_ptr = (const uint8_t *)(uintptr_t)bbo->buffer;
            *out_len = (size_t)bbo->length;
            return true;
        }
    }
    // Fallback: read first BINDER_TYPE_PTR as hidl_vec_wire directly.
    for (size_t i = 0; i < obj_count; i++) {
        if (offs[i] + sizeof(struct binder_buffer_object) > tr->data_size) continue;
        const struct binder_buffer_object *bbo = (const struct binder_buffer_object *)(base + offs[i]);
        if (bbo->hdr.type == BINDER_TYPE_PTR && bbo->length >= sizeof(struct hidl_vec_wire)) {
            const struct hidl_vec_wire *vec = (const struct hidl_vec_wire *)(uintptr_t)bbo->buffer;
            *out_ptr = (const uint8_t *)(uintptr_t)vec->buffer;
            *out_len = vec->size;
            return true;
        }
    }
    return false;
}

static void forward_to_bridge(uint8_t h4_type, const uint8_t *payload, size_t len) {
    if (len == 0 || payload == NULL) return;
    pthread_mutex_lock(&g_state_mu);
    int fd = g_hci_sock;
    pthread_mutex_unlock(&g_state_mu);
    if (fd < 0) return;

    uint8_t frame[4096];
    if (1U + len > sizeof(frame)) return;
    frame[0] = h4_type;
    memcpy(frame + 1, payload, len);

    pthread_mutex_lock(&g_sock_write_mu);
    (void)write_all_fd(fd, frame, 1U + len);
    pthread_mutex_unlock(&g_sock_write_mu);
}

static void handle_incoming_transaction(const struct binder_transaction_data *tr) {
    struct parcel_builder rep;
    parcel_init(&rep);

    switch (tr->code) {
        case TX_IBASE_INTERFACE_CHAIN: {
            static const char *const chain[3] = {DESC_BT_1_1, DESC_BT_1_0, DESC_IBASE};
            struct hidl_vec_wire vec;
            struct hidl_string_wire items[3];
            parcel_write_i32(&rep, 0);
            parcel_write_hidl_string_vec(&rep, &vec, items, chain, 3);
            binder_send_reply(&rep);
            return;
        }
        case TX_IBASE_INTERFACE_DESCRIPTOR: {
            struct hidl_string_wire sw;
            parcel_write_i32(&rep, 0);
            parcel_write_hidl_string(&rep, &sw, DESC_BT_1_1);
            binder_send_reply(&rep);
            return;
        }
        case TX_IBASE_GET_HASH_CHAIN: {
            struct hidl_vec_wire vec;
            vec.buffer = 0;
            vec.size = 3;
            vec.owns_buffer = 1;
            parcel_write_i32(&rep, 0);
            size_t vec_idx = parcel_write_buffer_obj(&rep, &vec, sizeof(vec), false, 0, 0);
            (void)parcel_write_buffer_obj(&rep, BT_HASH_CHAIN, sizeof(BT_HASH_CHAIN), true, vec_idx, 0);
            binder_send_reply(&rep);
            return;
        }
        case TX_IBASE_GET_DEBUG_INFO: {
            struct hidl_debug_info_wire dbg;
            memset(&dbg, 0, sizeof(dbg));
            dbg.pid = (int32_t)getpid();
            dbg.ptr = 0;
            dbg.arch = (sizeof(void *) == 8U) ? 1 /* IS_64BIT */ : 2 /* IS_32BIT */;
            parcel_write_i32(&rep, 0);
            (void)parcel_write_buffer_obj(&rep, &dbg, sizeof(dbg), false, 0, 0);
            binder_send_reply(&rep);
            return;
        }
        case TX_IBASE_DEBUG:
        case TX_IBASE_SET_HAL_INSTRUMENTATION:
        case TX_IBASE_PING:
        case TX_IBASE_NOTIFY_SYSPROPS_CHANGED: {
            parcel_write_i32(&rep, 0);
            binder_send_reply(&rep);
            return;
        }
        case TX_BT_INITIALIZE:
        case TX_BT_INITIALIZE_1_1: {
            uint32_t handle = 0;
            if (extract_first_handle(tr, &handle)) {
                close_active_session();
                binder_acquire_handle(handle);

                struct reader_args *ra = calloc(1, sizeof(*ra));
                if (ra != NULL) {
                    pthread_mutex_lock(&g_state_mu);
                    g_has_cb = true;
                    g_cb_handle = handle;
                    g_session_gen++;
                    ra->gen = g_session_gen;
                    ra->cb_handle = handle;
                    if (pthread_create(&g_reader_thread, NULL, hci_reader_main, ra) == 0) {
                        g_reader_running = true;
                    } else {
                        free(ra);
                    }
                    pthread_mutex_unlock(&g_state_mu);
                }
            }
            parcel_write_i32(&rep, 0);
            binder_send_reply(&rep);
            return;
        }
        case TX_BT_SEND_HCI_CMD: {
            const uint8_t *ptr = NULL;
            size_t len = 0;
            if (extract_hidl_vec_u8(tr, &ptr, &len)) {
                forward_to_bridge(0x01U, ptr, len);
            }
            parcel_write_i32(&rep, 0);
            binder_send_reply(&rep);
            return;
        }
        case TX_BT_SEND_ACL: {
            const uint8_t *ptr = NULL;
            size_t len = 0;
            if (extract_hidl_vec_u8(tr, &ptr, &len)) {
                forward_to_bridge(0x02U, ptr, len);
            }
            parcel_write_i32(&rep, 0);
            binder_send_reply(&rep);
            return;
        }
        case TX_BT_SEND_SCO:
        case TX_BT_SEND_ISO: {
            parcel_write_i32(&rep, 0);
            binder_send_reply(&rep);
            return;
        }
        case TX_BT_CLOSE: {
            close_active_session();
            parcel_write_i32(&rep, 0);
            binder_send_reply(&rep);
            return;
        }
        default: {
            parcel_write_i32(&rep, 0);
            binder_send_reply(&rep);
            return;
        }
    }
}

static void *worker_thread_main(void *arg);

static void binder_loop_forever(bool is_main) {
    uint32_t enter_cmd = is_main ? BC_ENTER_LOOPER : BC_REGISTER_LOOPER;
    binder_write_cmd(&enter_cmd, sizeof(enter_cmd));

    uint8_t rbuf[4096];
    for (;;) {
        struct binder_write_read bwr;
        memset(&bwr, 0, sizeof(bwr));
        bwr.read_buffer = (binder_uintptr_t)rbuf;
        bwr.read_size = sizeof(rbuf);
        if (ioctl(g_binder_fd, BINDER_WRITE_READ, &bwr) < 0) {
            if (errno == EINTR) continue;
            fprintf(stderr, "neodesk-bt-hal: BINDER_WRITE_READ error: %s\n", strerror(errno));
            sleep(1);
            continue;
        }
        size_t pos = 0;
        while (pos + sizeof(uint32_t) <= (size_t)bwr.read_consumed) {
            uint32_t cmd = 0;
            memcpy(&cmd, rbuf + pos, sizeof(cmd));
            pos += sizeof(cmd);
            switch (cmd) {
                case BR_NOOP:
                case BR_TRANSACTION_COMPLETE:
                    break;
                case BR_SPAWN_LOOPER: {
                    pthread_t wt;
                    if (pthread_create(&wt, NULL, worker_thread_main, (void *)1) == 0) {
                        pthread_detach(wt);
                    }
                    break;
                }
                case BR_DEAD_BINDER:
                case BR_CLEAR_DEATH_NOTIFICATION_DONE: {
                    binder_uintptr_t cookie = 0;
                    if (pos + sizeof(cookie) > (size_t)bwr.read_consumed) break;
                    memcpy(&cookie, rbuf + pos, sizeof(cookie));
                    pos += sizeof(cookie);
                    if (cmd == BR_DEAD_BINDER) {
                        struct {
                            uint32_t ack;
                            binder_uintptr_t cookie;
                        } __attribute__((packed)) done = {BC_DEAD_BINDER_DONE, cookie};
                        binder_write_cmd(&done, sizeof(done));
                    }
                    break;
                }
                case BR_ERROR: {
                    if (pos + sizeof(int32_t) <= (size_t)bwr.read_consumed) pos += sizeof(int32_t);
                    break;
                }
                case BR_INCREFS:
                case BR_ACQUIRE:
                case BR_RELEASE:
                case BR_DECREFS: {
                    struct binder_ptr_cookie pc;
                    if (pos + sizeof(pc) > (size_t)bwr.read_consumed) break;
                    memcpy(&pc, rbuf + pos, sizeof(pc));
                    pos += sizeof(pc);
                    if (cmd == BR_INCREFS || cmd == BR_ACQUIRE) {
                        struct {
                            uint32_t ack;
                            struct binder_ptr_cookie pc;
                        } __attribute__((packed)) done = {
                            .ack = (cmd == BR_INCREFS) ? BC_INCREFS_DONE : BC_ACQUIRE_DONE,
                            .pc = pc,
                        };
                        binder_write_cmd(&done, sizeof(done));
                    }
                    break;
                }
                case BR_TRANSACTION: {
                    struct binder_transaction_data tr;
                    if (pos + sizeof(tr) > (size_t)bwr.read_consumed) break;
                    memcpy(&tr, rbuf + pos, sizeof(tr));
                    pos += sizeof(tr);
                    handle_incoming_transaction(&tr);
                    binder_free_buffer(tr.data.ptr.buffer);
                    break;
                }
                default:
                    break;
            }
        }
    }
}

static void *worker_thread_main(void *arg) {
    bool requested = (arg != NULL);
    binder_loop_forever(!requested);
    return NULL;
}

static bool register_with_hwservicemanager(void) {
    static const char *const chain[3] = {DESC_BT_1_1, DESC_BT_1_0, DESC_IBASE};

    for (int attempt = 0; attempt < 30; attempt++) {
        // Prefer IServiceManager@1.2::addWithChain("default", service, chain)
        {
            struct parcel_builder req;
            struct hidl_string_wire name_sw;
            struct hidl_vec_wire vec;
            struct hidl_string_wire chain_items[3];
            parcel_init(&req);
            parcel_write_cstr(&req, DESC_SM_1_2);
            parcel_write_hidl_string(&req, &name_sw, "default");
            parcel_write_local_binder(&req, LOCAL_BT_OBJ_PTR, LOCAL_BT_OBJ_COOKIE);
            parcel_write_hidl_string_vec(&req, &vec, chain_items, chain, 3);
            int32_t st = -1;
            if (binder_transact_sync(0, TX_SM_ADD_WITH_CHAIN, &req, &st) == 0 && st == 0) {
                return true;
            }
        }
        // Fallback to IServiceManager@1.0::add("default", service)
        {
            struct parcel_builder req;
            struct hidl_string_wire name_sw;
            parcel_init(&req);
            parcel_write_cstr(&req, DESC_SM_1_0);
            parcel_write_hidl_string(&req, &name_sw, "default");
            parcel_write_local_binder(&req, LOCAL_BT_OBJ_PTR, LOCAL_BT_OBJ_COOKIE);
            int32_t st = -1;
            if (binder_transact_sync(0, TX_SM_ADD, &req, &st) == 0 && st == 0) {
                return true;
            }
        }
        usleep(500000);  // wait for hwservicemanager startup
    }
    return false;
}

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;
    signal(SIGPIPE, SIG_IGN);

    const char *env_sock = getenv("NEODESK_BLE_HCI_SOCK");
    if (env_sock != NULL && env_sock[0] != '\0') {
        g_sock_path = env_sock;
    }

    g_binder_fd = open(HWBINDER_DEV, O_RDWR | O_CLOEXEC);
    if (g_binder_fd < 0) {
        fprintf(stderr, "neodesk-bt-hal: open(%s) failed: %s\n", HWBINDER_DEV, strerror(errno));
        return 1;
    }

    struct binder_version ver = {0};
    if (ioctl(g_binder_fd, BINDER_VERSION, &ver) < 0 || ver.protocol_version != BINDER_CURRENT_PROTOCOL_VERSION) {
        fprintf(stderr, "neodesk-bt-hal: incompatible binder protocol version %d\n", ver.protocol_version);
        return 1;
    }

    uint32_t max_threads = 4;
    (void)ioctl(g_binder_fd, BINDER_SET_MAX_THREADS, &max_threads);

    g_binder_map = mmap(NULL, HWBINDER_MMAP_SIZE, PROT_READ, MAP_PRIVATE, g_binder_fd, 0);
    if (g_binder_map == MAP_FAILED) {
        fprintf(stderr, "neodesk-bt-hal: mmap(%s) failed: %s\n", HWBINDER_DEV, strerror(errno));
        return 1;
    }

    // Start two background binder worker threads so hwservicemanager callbacks never stall registration.
    for (int i = 0; i < 2; i++) {
        pthread_t wt;
        if (pthread_create(&wt, NULL, worker_thread_main, NULL) == 0) {
            pthread_detach(wt);
        }
    }

    if (!register_with_hwservicemanager()) {
        fprintf(stderr, "neodesk-bt-hal: failed to register %s/default with hwservicemanager\n", DESC_BT_1_1);
        return 1;
    }

    fprintf(stderr, "neodesk-bt-hal: registered %s/default (bridge=%s)\n", DESC_BT_1_1, g_sock_path);
    binder_loop_forever(true);
    return 0;
}
