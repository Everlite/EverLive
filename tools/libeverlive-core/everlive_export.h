/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_export.h — Shared symbol-visibility macro for libeverlive-core
 * and preload shims.
 */

#ifndef EVERLIVE_EXPORT_H
#define EVERLIVE_EXPORT_H

#if defined(__GNUC__) || defined(__clang__)
#define EVERLIVE_API __attribute__((visibility("default")))
#else
#define EVERLIVE_API
#endif

#endif /* EVERLIVE_EXPORT_H */
