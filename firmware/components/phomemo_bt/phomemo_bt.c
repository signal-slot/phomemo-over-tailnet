#include "phomemo_bt.h"

#include <string.h>

#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "host/ble_hs.h"
#include "host/util/util.h"
#include "nimble/nimble_port.h"
#include "nimble/nimble_port_freertos.h"

#define SERVICE 0xff00
#define WRITE 0xff02
#define NOTIFY 0xff03
#define CCCD 0x2902

// Given by the host's callbacks when the step a call waits for is over.
static SemaphoreHandle_t step;
static SemaphoreHandle_t printed;
static SemaphoreHandle_t gone;
// Given when the printer says whether it has paper (`1a 06 88` or `89`).
static SemaphoreHandle_t paper_said;
static volatile uint8_t paper;
static volatile int step_status;
static volatile int synced;
static uint8_t own_addr_type;
static volatile uint16_t conn = BLE_HS_CONN_HANDLE_NONE;
static uint16_t svc_start, svc_end, tx_handle, rx_handle, cccd_handle;
// Notifications since the connection was made, and the last one's start.
static volatile uint32_t notified;
static volatile uint32_t last_notification;

static void done(int status)
{
    step_status = status;
    xSemaphoreGive(step);
}

static int wait_step(uint32_t ms)
{
    if (xSemaphoreTake(step, pdMS_TO_TICKS(ms)) != pdTRUE) {
        return PHOMEMO_BT_TIMEOUT;
    }
    return step_status;
}

// The callbacks run in the host's task.
static int on_gap(struct ble_gap_event *e, void *arg)
{
    switch (e->type) {
    case BLE_GAP_EVENT_CONNECT:
        if (e->connect.status == 0) {
            conn = e->connect.conn_handle;
        }
        done(e->connect.status);
        break;
    case BLE_GAP_EVENT_DISCONNECT:
        conn = BLE_HS_CONN_HANDLE_NONE;
        xSemaphoreGive(gone);
        break;
    case BLE_GAP_EVENT_NOTIFY_RX: {
        uint8_t buf[3] = {0, 0, 0};
        uint16_t len = OS_MBUF_PKTLEN(e->notify_rx.om);
        os_mbuf_copydata(e->notify_rx.om, 0, len < 3 ? len : 3, buf);
        notified++;
        last_notification = (uint32_t)len << 24 | buf[0] << 16 | buf[1] << 8 | buf[2];
        if (e->notify_rx.attr_handle == rx_handle && len == 3 && buf[0] == 0x1a) {
            if (buf[1] == 0x0f && buf[2] == 0x0c) {
                xSemaphoreGive(printed);
            } else if (buf[1] == 0x06) {
                paper = buf[2];
                xSemaphoreGive(paper_said);
            }
        }
        break;
    }
    default:
        break;
    }
    return 0;
}

static int on_mtu(uint16_t c, const struct ble_gatt_error *error, uint16_t mtu, void *arg)
{
    done(error->status);
    return 0;
}

static int on_service(uint16_t c, const struct ble_gatt_error *error,
                      const struct ble_gatt_svc *service, void *arg)
{
    if (error->status == 0) {
        svc_start = service->start_handle;
        svc_end = service->end_handle;
    } else {
        done(error->status == BLE_HS_EDONE ? 0 : error->status);
    }
    return 0;
}

static int on_characteristic(uint16_t c, const struct ble_gatt_error *error,
                             const struct ble_gatt_chr *chr, void *arg)
{
    if (error->status == 0) {
        uint16_t uuid = ble_uuid_u16(&chr->uuid.u);
        if (uuid == WRITE) {
            tx_handle = chr->val_handle;
        } else if (uuid == NOTIFY) {
            rx_handle = chr->val_handle;
        }
    } else {
        done(error->status == BLE_HS_EDONE ? 0 : error->status);
    }
    return 0;
}

static int on_descriptor(uint16_t c, const struct ble_gatt_error *error, uint16_t chr_val_handle,
                         const struct ble_gatt_dsc *dsc, void *arg)
{
    if (error->status == 0) {
        if (ble_uuid_u16(&dsc->uuid.u) == CCCD && cccd_handle == 0) {
            cccd_handle = dsc->handle;
        }
    } else {
        done(error->status == BLE_HS_EDONE ? 0 : error->status);
    }
    return 0;
}

static int on_write(uint16_t c, const struct ble_gatt_error *error, struct ble_gatt_attr *attr,
                    void *arg)
{
    done(error->status);
    return 0;
}

static void on_sync(void)
{
    ble_hs_util_ensure_addr(0);
    ble_hs_id_infer_auto(0, &own_addr_type);
    synced = 1;
}

static void on_reset(int reason)
{
    synced = 0;
}

static void host_task(void *arg)
{
    nimble_port_run();
    nimble_port_freertos_deinit();
}

int phomemo_bt_start(void)
{
    step = xSemaphoreCreateBinary();
    printed = xSemaphoreCreateBinary();
    gone = xSemaphoreCreateBinary();
    paper_said = xSemaphoreCreateBinary();
    if (!step || !printed || !gone || !paper_said) {
        return -1;
    }
    int e = nimble_port_init();
    if (e != 0) {
        return e;
    }
    ble_hs_cfg.sync_cb = on_sync;
    ble_hs_cfg.reset_cb = on_reset;
    nimble_port_freertos_init(host_task);
    return 0;
}

// What is found on the printer once it is connected.
static int discover(void)
{
    const ble_uuid16_t service = BLE_UUID16_INIT(SERVICE);
    static const uint8_t notifications_on[2] = {0x01, 0x00};
    int rc;

    rc = ble_gattc_exchange_mtu(conn, on_mtu, NULL);
    if (rc == 0) {
        rc = wait_step(5000);
    }
    if (rc != 0) {
        return rc;
    }
    rc = ble_gattc_disc_svc_by_uuid(conn, &service.u, on_service, NULL);
    if (rc == 0) {
        rc = wait_step(5000);
    }
    if (rc != 0) {
        return rc;
    }
    if (svc_start == 0) {
        return PHOMEMO_BT_NOT_A_PRINTER;
    }
    rc = ble_gattc_disc_all_chrs(conn, svc_start, svc_end, on_characteristic, NULL);
    if (rc == 0) {
        rc = wait_step(5000);
    }
    if (rc != 0) {
        return rc;
    }
    if (tx_handle == 0 || rx_handle == 0) {
        return PHOMEMO_BT_NOT_A_PRINTER;
    }
    rc = ble_gattc_disc_all_dscs(conn, rx_handle, svc_end, on_descriptor, NULL);
    if (rc == 0) {
        rc = wait_step(5000);
    }
    if (rc != 0) {
        return rc;
    }
    if (cccd_handle == 0) {
        return PHOMEMO_BT_NOT_A_PRINTER;
    }
    rc = ble_gattc_write_flat(conn, cccd_handle, notifications_on, 2, on_write, NULL);
    if (rc == 0) {
        rc = wait_step(5000);
    }
    return rc;
}

int phomemo_bt_connect(const uint8_t addr[6], uint32_t timeout_ms)
{
    if (!synced) {
        return PHOMEMO_BT_NOT_READY;
    }
    if (conn != BLE_HS_CONN_HANDLE_NONE) {
        phomemo_bt_disconnect();
    }
    ble_addr_t peer = {.type = BLE_ADDR_PUBLIC};
    memcpy(peer.val, addr, 6);
    svc_start = svc_end = tx_handle = rx_handle = cccd_handle = 0;
    notified = 0;
    last_notification = 0;
    xSemaphoreTake(step, 0);
    xSemaphoreTake(printed, 0);
    xSemaphoreTake(gone, 0);
    int rc = ble_gap_connect(own_addr_type, &peer, timeout_ms, NULL, on_gap, NULL);
    if (rc != 0) {
        return rc;
    }
    // The host ends the attempt itself after `timeout_ms`, with an event.
    rc = wait_step(timeout_ms + 3000);
    if (rc == PHOMEMO_BT_TIMEOUT) {
        ble_gap_conn_cancel();
    }
    if (rc != 0) {
        return rc;
    }
    rc = discover();
    if (rc != 0) {
        phomemo_bt_disconnect();
    }
    return rc;
}

int phomemo_bt_mtu(void)
{
    return conn == BLE_HS_CONN_HANDLE_NONE ? 0 : ble_att_mtu(conn);
}

void phomemo_bt_stats(uint32_t out[6])
{
    out[0] = notified;
    out[1] = last_notification;
    out[2] = tx_handle;
    out[3] = rx_handle;
    out[4] = cccd_handle;
    out[5] = conn == BLE_HS_CONN_HANDLE_NONE ? 0 : ble_att_mtu(conn);
}

int phomemo_bt_write(const uint8_t *data, uint16_t len)
{
    for (int tries = 0; tries < 300; tries++) {
        if (conn == BLE_HS_CONN_HANDLE_NONE) {
            return BLE_HS_ENOTCONN;
        }
        int rc = ble_gattc_write_no_rsp_flat(conn, tx_handle, data, len);
        if (rc != BLE_HS_ENOMEM) {
            return rc;
        }
        vTaskDelay(pdMS_TO_TICKS(10));
    }
    return BLE_HS_ENOMEM;
}

int phomemo_bt_paper(uint32_t timeout_ms)
{
    static const uint8_t ask[3] = {0x1f, 0x11, 0x11};
    xSemaphoreTake(paper_said, 0);
    int rc = phomemo_bt_write(ask, sizeof ask);
    if (rc != 0) {
        return PHOMEMO_BT_TIMEOUT;
    }
    if (xSemaphoreTake(paper_said, pdMS_TO_TICKS(timeout_ms)) != pdTRUE) {
        return PHOMEMO_BT_TIMEOUT;
    }
    return paper;
}

int phomemo_bt_wait_printed(uint32_t timeout_ms)
{
    return xSemaphoreTake(printed, pdMS_TO_TICKS(timeout_ms)) == pdTRUE ? 0 : PHOMEMO_BT_TIMEOUT;
}

void phomemo_bt_disconnect(void)
{
    uint16_t c = conn;
    if (c != BLE_HS_CONN_HANDLE_NONE && ble_gap_terminate(c, BLE_ERR_REM_USER_CONN_TERM) == 0) {
        xSemaphoreTake(gone, pdMS_TO_TICKS(3000));
    }
}
