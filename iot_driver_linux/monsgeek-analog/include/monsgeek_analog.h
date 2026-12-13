/*
 * monsgeek_analog.h - analog key values for MonsGeek/Akko magnetic keyboards.
 *
 * Values are 0.0-1.0 (fraction of usable key travel), indexed by USB HID usage
 * code. Functions returning float use negative values for errors, mirroring the
 * Wooting Analog SDK convention.
 *
 * The library keeps a lock-free seqlock table: a background reader publishes
 * whole frames, applications read them without blocking.
 */
#ifndef MONSGEEK_ANALOG_H
#define MONSGEEK_ANALOG_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Open the first supported keyboard and start reading. Returns 1 on success
 * (or if already running) and a negative RESULT_* code on error. */
int32_t monsgeek_analog_initialise(void);

/* Stop reading and release the device. Returns 1. */
int32_t monsgeek_analog_uninitialise(void);

/* 1 if a reader is active, 0 otherwise. */
int32_t monsgeek_analog_is_initialised(void);

/* Read one key's analog value (0.0-1.0), or a negative value on error. */
float monsgeek_analog_read_analog(uint16_t code);

/* Fill both buffers with pressed keys; returns the count written. */
int32_t monsgeek_analog_read_full_buffer(uint16_t *code_buffer,
                                        float *analog_buffer,
                                        uint32_t len);

/* Publish one key/value (used by a device reader in another process/language). */
void monsgeek_analog_publish(uint16_t code, float value);

#ifdef __cplusplus
}
#endif

#endif /* MONSGEEK_ANALOG_H */
