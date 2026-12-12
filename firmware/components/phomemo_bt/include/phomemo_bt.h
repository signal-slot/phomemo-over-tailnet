// The printer's connection: a Bluetooth LE central on NimBLE that connects
// to one Phomemo printer, writes to its characteristic 0xff02 and hears
// 0xff03. Every call blocks, and one thread calls at a time.
//
// Results: 0, a NimBLE host code (BLE_HS_*, positive), or one of these.
#pragma once

#include <stdint.h>

#define PHOMEMO_BT_TIMEOUT (-1)
#define PHOMEMO_BT_NOT_READY (-2)
// It has no service 0xff00 with 0xff02 and 0xff03.
#define PHOMEMO_BT_NOT_A_PRINTER (-3)

// Starts the controller and the host. Returns an esp_err_t.
int phomemo_bt_start(void);
// Connects to the public address `addr` (lowest byte first), finds the
// characteristics and turns the notifications on.
int phomemo_bt_connect(const uint8_t addr[6], uint32_t timeout_ms);
// The connection's ATT MTU: a write carries 3 bytes less.
int phomemo_bt_mtu(void);
// Writes without response; waits while the host has no buffer.
int phomemo_bt_write(const uint8_t *data, uint16_t len);
// Asks the printer whether it has paper: 0x89 with paper over its sensor,
// 0x88 without, PHOMEMO_BT_TIMEOUT when it does not say.
int phomemo_bt_paper(uint32_t timeout_ms);
// Waits for the printer to say that it printed (`1a 0f 0c`).
int phomemo_bt_wait_printed(uint32_t timeout_ms);
void phomemo_bt_disconnect(void);
// For finding faults: notifications since the connection was made, the
// last one (length, then its first three bytes), the handles of 0xff02,
// 0xff03 and its descriptor, and the MTU.
void phomemo_bt_stats(uint32_t out[6]);
