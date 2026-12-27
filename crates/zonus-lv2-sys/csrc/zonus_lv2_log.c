/* The LV2 log feature for a Rust host: its two functions are variadic, which stable Rust cannot
   define, so they format here and hand the finished line to a plain callback. */

#include <lv2/log/log.h>

#include <stdarg.h>
#include <stdio.h>
#include <stdint.h>

typedef void (*ZonusLv2LogSink)(void* context, LV2_URID type, const char* message);

typedef struct {
  ZonusLv2LogSink sink;
  void*           context;
} ZonusLv2Log;

static int zonus_lv2_vprintf(LV2_Log_Handle handle, LV2_URID type, const char* fmt, va_list ap)
{
  const ZonusLv2Log* const log = (const ZonusLv2Log*)handle;
  char                     line[1024];
  const int                n = vsnprintf(line, sizeof(line), fmt, ap);
  if (log && log->sink) {
    log->sink(log->context, type, line);
  }
  return n;
}

static int zonus_lv2_printf(LV2_Log_Handle handle, LV2_URID type, const char* fmt, ...)
{
  va_list ap;
  va_start(ap, fmt);
  const int n = zonus_lv2_vprintf(handle, type, fmt, ap);
  va_end(ap);
  return n;
}

/* Fills `out` to call `sink` with each line; `storage` (two pointers) must outlive `out`. */
void zonus_lv2_log_init(LV2_Log_Log* out, void* storage, ZonusLv2LogSink sink, void* context)
{
  ZonusLv2Log* const log = (ZonusLv2Log*)storage;
  log->sink              = sink;
  log->context           = context;
  out->handle            = log;
  out->printf            = zonus_lv2_printf;
  out->vprintf           = zonus_lv2_vprintf;
}
