#pragma once
#include <stdbool.h>
#include <stdint.h>

// All pointers are borrowed only for the duration of this call.
typedef void (*DoudiveTextObserver)(void *, const char *, float, double, double, double, double);
bool doudive_read_text(const uint8_t *, uint32_t, uint32_t, uint32_t, bool, DoudiveTextObserver, void *);
bool doudive_same_reading(const char *left, const char *right);
