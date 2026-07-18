/*
 * Modern C implementation of the QRes display-mode workflow.
 *
 * This file is derived from static analysis of QRes.exe v1.1, but it is not
 * source-compatible with the 2003 program. It intentionally removes Windows
 * 9x handling and the legacy slash-option parser. The program targets modern
 * Windows, uses Unicode Win32 APIs, validates exact driver modes, checks every
 * display change, and reports meaningful process exit codes.
 */

#define UNICODE
#define WIN32_LEAN_AND_MEAN

#include <windows.h>

#include <errno.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <wchar.h>

enum {
  QRES_EXIT_OK = 0,
  QRES_EXIT_RUNTIME_ERROR = 1,
  QRES_EXIT_ARGUMENT_ERROR = 2,
  QRES_MAX_DIMENSION = 16000,
  QRES_MAX_BITS_PER_PIXEL = 128,
  QRES_MAX_REFRESH_HZ = 1000,
  QRES_ERROR_CAPACITY = 256
};

typedef enum Action {
  ACTION_NONE,
  ACTION_HELP,
  ACTION_VERSION,
  ACTION_CURRENT,
  ACTION_LIST,
  ACTION_SET
} Action;

typedef enum Persistence {
  PERSISTENCE_DYNAMIC,
  PERSISTENCE_REGISTRY
} Persistence;

typedef struct DisplayMode {
  DWORD width;
  DWORD height;
  DWORD bits_per_pixel;
  DWORD refresh_hz;
} DisplayMode;

typedef struct Options {
  Action action;
  Persistence persistence;
  bool persist_seen;
  bool width_seen;
  bool height_seen;
  bool bits_seen;
  bool refresh_seen;
  DWORD width;
  DWORD height;
  DWORD bits_per_pixel;
  DWORD refresh_hz;
} Options;

typedef struct ParseError {
  wchar_t message[QRES_ERROR_CAPACITY];
} ParseError;

typedef struct ModeOptionSpec {
  const wchar_t *name;
  DWORD minimum;
  DWORD maximum;
  bool *seen;
  DWORD *destination;
} ModeOptionSpec;

static void set_error(ParseError *error, const wchar_t *format, ...) {
  va_list arguments;

  va_start(arguments, format);
  _vsnwprintf_s(error->message, _countof(error->message), _TRUNCATE, format,
                arguments);
  va_end(arguments);
}

static bool write_output(FILE *stream, const wchar_t *format, ...) {
  va_list arguments;
  int result;

  va_start(arguments, format);
  result = vfwprintf(stream, format, arguments);
  va_end(arguments);
  return result >= 0;
}

static bool display_mode_is_valid(DisplayMode mode) {
  return mode.width > 0 && mode.height > 0 && mode.bits_per_pixel > 0 &&
         mode.refresh_hz > 0;
}

static bool display_modes_equal(DisplayMode left, DisplayMode right) {
  return left.width == right.width && left.height == right.height &&
         left.bits_per_pixel == right.bits_per_pixel &&
         left.refresh_hz == right.refresh_hz;
}

static bool select_action(Options *options, Action action, const wchar_t *name,
                          ParseError *error) {
  if (options->action == ACTION_NONE) {
    options->action = action;
    return true;
  }
  if (options->action == ACTION_SET && action == ACTION_SET) {
    return true;
  }

  set_error(error, L"conflicting or repeated action: %ls", name);
  return false;
}

static bool split_value_option(const wchar_t *argument, const wchar_t *name,
                               const wchar_t **inline_value) {
  size_t argument_length = wcslen(argument);
  size_t name_length = wcslen(name);

  if (argument_length < name_length ||
      wcsncmp(argument, name, name_length) != 0) {
    return false;
  }
  if (argument[name_length] == L'\0') {
    *inline_value = NULL;
    return true;
  }
  if (argument[name_length] == L'=') {
    *inline_value = argument + name_length + 1;
    return true;
  }
  return false;
}

static bool parse_number(const wchar_t *name, const wchar_t *text,
                         DWORD minimum, DWORD maximum, DWORD *result,
                         ParseError *error) {
  const wchar_t *cursor = text;
  wchar_t *end = NULL;
  unsigned long value;

  if (*cursor == L'\0') {
    set_error(error, L"%ls requires a value", name);
    return false;
  }
  while (*cursor != L'\0') {
    if (*cursor < L'0' || *cursor > L'9') {
      set_error(error, L"%ls requires an unsigned decimal integer: %ls", name,
                text);
      return false;
    }
    ++cursor;
  }

  errno = 0;
  value = wcstoul(text, &end, 10);
  if (errno == ERANGE || end == text || *end != L'\0') {
    set_error(error, L"%ls is outside the supported integer range: %ls", name,
              text);
    return false;
  }
  if (value < minimum || value > maximum) {
    set_error(error, L"%ls must be in the range %lu..%lu: %lu", name,
              (unsigned long)minimum, (unsigned long)maximum, value);
    return false;
  }

  *result = (DWORD)value;
  return true;
}

static bool parse_mode_option(int argc, wchar_t *const argv[], int *index,
                              const wchar_t *inline_value,
                              const ModeOptionSpec *spec, Options *options,
                              ParseError *error) {
  const wchar_t *value = inline_value;

  if (*spec->seen) {
    set_error(error, L"repeated option: %ls", spec->name);
    return false;
  }
  if (value == NULL) {
    if (*index + 1 >= argc) {
      set_error(error, L"%ls requires a value", spec->name);
      return false;
    }
    ++*index;
    value = argv[*index];
  }
  if (!parse_number(spec->name, value, spec->minimum, spec->maximum,
                    spec->destination, error)) {
    return false;
  }
  if (!select_action(options, ACTION_SET, spec->name, error)) {
    return false;
  }

  *spec->seen = true;
  return true;
}

static bool parse_options(int argc, wchar_t *const argv[], Options *options,
                          ParseError *error) {
  int index;

  ZeroMemory(options, sizeof(*options));
  options->persistence = PERSISTENCE_DYNAMIC;
  error->message[0] = L'\0';

  for (index = 0; index < argc; ++index) {
    const wchar_t *argument = argv[index];
    const wchar_t *inline_value = NULL;
    ModeOptionSpec spec;

    if (wcscmp(argument, L"-h") == 0 || wcscmp(argument, L"--help") == 0) {
      if (!select_action(options, ACTION_HELP, argument, error)) {
        return false;
      }
    } else if (wcscmp(argument, L"--version") == 0) {
      if (!select_action(options, ACTION_VERSION, argument, error)) {
        return false;
      }
    } else if (wcscmp(argument, L"--current") == 0) {
      if (!select_action(options, ACTION_CURRENT, argument, error)) {
        return false;
      }
    } else if (wcscmp(argument, L"--list") == 0) {
      if (!select_action(options, ACTION_LIST, argument, error)) {
        return false;
      }
    } else if (wcscmp(argument, L"--persist") == 0) {
      if (options->persist_seen) {
        set_error(error, L"repeated option: --persist");
        return false;
      }
      options->persist_seen = true;
      options->persistence = PERSISTENCE_REGISTRY;
    } else if (split_value_option(argument, L"--width", &inline_value)) {
      spec = (ModeOptionSpec){L"--width", 1, QRES_MAX_DIMENSION,
                              &options->width_seen, &options->width};
      if (!parse_mode_option(argc, argv, &index, inline_value, &spec, options,
                             error)) {
        return false;
      }
    } else if (split_value_option(argument, L"--height", &inline_value)) {
      spec = (ModeOptionSpec){L"--height", 1, QRES_MAX_DIMENSION,
                              &options->height_seen, &options->height};
      if (!parse_mode_option(argc, argv, &index, inline_value, &spec, options,
                             error)) {
        return false;
      }
    } else if (split_value_option(argument, L"--bits", &inline_value)) {
      spec = (ModeOptionSpec){L"--bits", 1, QRES_MAX_BITS_PER_PIXEL,
                              &options->bits_seen, &options->bits_per_pixel};
      if (!parse_mode_option(argc, argv, &index, inline_value, &spec, options,
                             error)) {
        return false;
      }
    } else if (split_value_option(argument, L"--refresh", &inline_value)) {
      spec = (ModeOptionSpec){L"--refresh", 1, QRES_MAX_REFRESH_HZ,
                              &options->refresh_seen, &options->refresh_hz};
      if (!parse_mode_option(argc, argv, &index, inline_value, &spec, options,
                             error)) {
        return false;
      }
    } else {
      set_error(error, L"unknown option: %ls", argument);
      return false;
    }
  }

  if (options->action == ACTION_NONE) {
    if (options->persist_seen) {
      set_error(error, L"--persist requires display-mode fields");
      return false;
    }
    options->action = ACTION_HELP;
  }
  if (options->persist_seen && options->action != ACTION_SET) {
    set_error(error, L"--persist can only be used with display-mode fields");
    return false;
  }
  if (options->action == ACTION_SET &&
      options->width_seen != options->height_seen) {
    set_error(error, L"--width and --height must be provided together; aspect "
                     L"ratio is not guessed");
    return false;
  }

  return true;
}

static bool resolve_target_mode(const Options *options, DisplayMode current,
                                const DisplayMode *available,
                                size_t available_count, DisplayMode *target,
                                ParseError *error) {
  size_t index;

  if (!display_mode_is_valid(current)) {
    set_error(error, L"the current display mode contains a zero-valued field");
    return false;
  }

  target->width = options->width_seen ? options->width : current.width;
  target->height = options->height_seen ? options->height : current.height;
  target->bits_per_pixel =
      options->bits_seen ? options->bits_per_pixel : current.bits_per_pixel;
  target->refresh_hz =
      options->refresh_seen ? options->refresh_hz : current.refresh_hz;

  for (index = 0; index < available_count; ++index) {
    if (display_modes_equal(*target, available[index])) {
      return true;
    }
  }

  set_error(
      error, L"the driver does not publish exact mode %lux%lu %lubpp @%luHz",
      (unsigned long)target->width, (unsigned long)target->height,
      (unsigned long)target->bits_per_pixel, (unsigned long)target->refresh_hz);
  return false;
}

#ifndef QRES_TEST

typedef struct ModeList {
  DisplayMode *items;
  size_t length;
  size_t capacity;
} ModeList;

static const wchar_t USAGE[] =
    L"QRes C - primary display mode tool\n"
    L"\n"
    L"Usage:\n"
    L"  QRes --current\n"
    L"  QRes --list\n"
    L"  QRes --width <pixels> --height <pixels> [--bits <n>] [--refresh <Hz>] "
    L"[--persist]\n"
    L"  QRes [--bits <n>] [--refresh <Hz>] [--persist]\n"
    L"\n"
    L"Options:\n"
    L"  --current          Show the current primary-display mode\n"
    L"  --list             List every mode published by the primary-display "
    L"driver\n"
    L"  --width <pixels>   Target width; requires --height\n"
    L"  --height <pixels>  Target height; requires --width\n"
    L"  --bits <n>         Target color depth; defaults to the current value\n"
    L"  --refresh <Hz>     Target refresh rate; defaults to the current value\n"
    L"  --persist          Write the mode to Windows display settings\n"
    L"  --version          Show version information\n"
    L"  -h, --help         Show this help\n"
    L"\n"
    L"Numeric options also accept --width=1440 syntax. Changes are dynamic by "
    L"default.\n";

static void fresh_devmode(DEVMODEW *mode) {
  ZeroMemory(mode, sizeof(*mode));
  mode->dmSize = (WORD)sizeof(*mode);
}

static DisplayMode display_mode_from_devmode(const DEVMODEW *mode) {
  DisplayMode result;

  result.width = mode->dmPelsWidth;
  result.height = mode->dmPelsHeight;
  result.bits_per_pixel = mode->dmBitsPerPel;
  result.refresh_hz = mode->dmDisplayFrequency;
  return result;
}

static bool read_current_mode(DisplayMode *mode) {
  DEVMODEW devmode;

  fresh_devmode(&devmode);
  if (!EnumDisplaySettingsW(NULL, ENUM_CURRENT_SETTINGS, &devmode)) {
    (void)write_output(
        stderr,
        L"Error: EnumDisplaySettingsW could not read the current mode\n");
    return false;
  }

  *mode = display_mode_from_devmode(&devmode);
  if (!display_mode_is_valid(*mode)) {
    (void)write_output(
        stderr, L"Error: Windows returned an invalid current display mode\n");
    return false;
  }
  return true;
}

static bool mode_list_contains(const ModeList *modes, DisplayMode mode) {
  size_t index;

  for (index = 0; index < modes->length; ++index) {
    if (display_modes_equal(modes->items[index], mode)) {
      return true;
    }
  }
  return false;
}

static bool mode_list_append_unique(ModeList *modes, DisplayMode mode) {
  DisplayMode *resized;
  size_t new_capacity;

  if (mode_list_contains(modes, mode)) {
    return true;
  }
  if (modes->length == modes->capacity) {
    new_capacity = modes->capacity == 0 ? 32 : modes->capacity * 2;
    if (new_capacity < modes->capacity ||
        new_capacity > SIZE_MAX / sizeof(*modes->items)) {
      return false;
    }
    resized = (DisplayMode *)realloc(modes->items,
                                     new_capacity * sizeof(*modes->items));
    if (resized == NULL) {
      return false;
    }
    modes->items = resized;
    modes->capacity = new_capacity;
  }

  modes->items[modes->length++] = mode;
  return true;
}

// qsort requires two adjacent const void * parameters.
// NOLINTNEXTLINE(bugprone-easily-swappable-parameters)
static int compare_modes(const void *left_pointer, const void *right_pointer) {
  const DisplayMode *left = (const DisplayMode *)left_pointer;
  const DisplayMode *right = (const DisplayMode *)right_pointer;

#define COMPARE_FIELD(field)                                                   \
  do {                                                                         \
    if (left->field < right->field) {                                          \
      return -1;                                                               \
    }                                                                          \
    if (left->field > right->field) {                                          \
      return 1;                                                                \
    }                                                                          \
  } while (0)

  COMPARE_FIELD(width);
  COMPARE_FIELD(height);
  COMPARE_FIELD(bits_per_pixel);
  COMPARE_FIELD(refresh_hz);

#undef COMPARE_FIELD

  return 0;
}

static bool collect_display_modes(ModeList *modes) {
  DWORD index = 0;

  ZeroMemory(modes, sizeof(*modes));
  for (;;) {
    DEVMODEW devmode;
    DisplayMode mode;

    fresh_devmode(&devmode);
    if (!EnumDisplaySettingsW(NULL, index, &devmode)) {
      break;
    }
    mode = display_mode_from_devmode(&devmode);
    if (display_mode_is_valid(mode) && !mode_list_append_unique(modes, mode)) {
      (void)write_output(
          stderr, L"Error: not enough memory to collect display modes\n");
      free(modes->items);
      ZeroMemory(modes, sizeof(*modes));
      return false;
    }
    if (index == MAXDWORD) {
      (void)write_output(stderr, L"Error: display-mode index overflow\n");
      free(modes->items);
      ZeroMemory(modes, sizeof(*modes));
      return false;
    }
    ++index;
  }

  if (modes->length == 0) {
    (void)write_output(
        stderr, L"Error: the driver did not publish any valid display modes\n");
    return false;
  }
  qsort(modes->items, modes->length, sizeof(*modes->items), compare_modes);
  return true;
}

static bool find_exact_devmode(DisplayMode target, DEVMODEW *result) {
  DWORD index = 0;

  for (;;) {
    DisplayMode candidate;

    fresh_devmode(result);
    if (!EnumDisplaySettingsW(NULL, index, result)) {
      return false;
    }
    candidate = display_mode_from_devmode(result);
    if (display_modes_equal(candidate, target)) {
      return true;
    }
    if (index == MAXDWORD) {
      return false;
    }
    ++index;
  }
}

static bool print_mode(FILE *stream, DisplayMode mode) {
  return write_output(stream, L"%lux%lu %lubpp @%luHz",
                      (unsigned long)mode.width, (unsigned long)mode.height,
                      (unsigned long)mode.bits_per_pixel,
                      (unsigned long)mode.refresh_hz);
}

static const wchar_t *display_change_name(LONG result) {
  switch (result) {
  case DISP_CHANGE_BADDUALVIEW:
    return L"DISP_CHANGE_BADDUALVIEW";
  case DISP_CHANGE_BADFLAGS:
    return L"DISP_CHANGE_BADFLAGS";
  case DISP_CHANGE_BADMODE:
    return L"DISP_CHANGE_BADMODE";
  case DISP_CHANGE_BADPARAM:
    return L"DISP_CHANGE_BADPARAM";
  case DISP_CHANGE_FAILED:
    return L"DISP_CHANGE_FAILED";
  case DISP_CHANGE_NOTUPDATED:
    return L"DISP_CHANGE_NOTUPDATED";
  case DISP_CHANGE_RESTART:
    return L"DISP_CHANGE_RESTART";
  default:
    return L"unknown result";
  }
}

static bool check_display_change(const wchar_t *operation, LONG result) {
  if (result == DISP_CHANGE_SUCCESSFUL) {
    return true;
  }

  (void)write_output(stderr, L"Error: %ls failed: %ls (%ld)\n", operation,
                     display_change_name(result), result);
  return false;
}

static int show_current_mode(void) {
  DisplayMode current;

  if (!read_current_mode(&current)) {
    return QRES_EXIT_RUNTIME_ERROR;
  }
  if (!print_mode(stdout, current) || !write_output(stdout, L"\n")) {
    return QRES_EXIT_RUNTIME_ERROR;
  }
  return QRES_EXIT_OK;
}

static int list_display_modes(void) {
  DisplayMode current;
  ModeList modes;
  size_t index;

  if (!read_current_mode(&current) || !collect_display_modes(&modes)) {
    return QRES_EXIT_RUNTIME_ERROR;
  }

  for (index = 0; index < modes.length; ++index) {
    bool is_current = display_modes_equal(modes.items[index], current);
    if (!print_mode(stdout, modes.items[index]) ||
        (is_current && !write_output(stdout, L" *")) ||
        !write_output(stdout, L"\n")) {
      free(modes.items);
      return QRES_EXIT_RUNTIME_ERROR;
    }
  }
  free(modes.items);
  return QRES_EXIT_OK;
}

static int apply_display_mode(const Options *options) {
  DisplayMode current;
  DisplayMode target;
  DisplayMode actual;
  ModeList modes;
  ParseError error;
  DEVMODEW devmode;
  DWORD flags;
  LONG result;

  if (!read_current_mode(&current) || !collect_display_modes(&modes)) {
    return QRES_EXIT_RUNTIME_ERROR;
  }
  if (!resolve_target_mode(options, current, modes.items, modes.length, &target,
                           &error)) {
    (void)write_output(stderr, L"Error: %ls\n", error.message);
    free(modes.items);
    return QRES_EXIT_ARGUMENT_ERROR;
  }
  free(modes.items);

  if (display_modes_equal(current, target) &&
      options->persistence == PERSISTENCE_DYNAMIC) {
    return write_output(stdout, L"Current mode is already ") &&
                   print_mode(stdout, current) && write_output(stdout, L"\n")
               ? QRES_EXIT_OK
               : QRES_EXIT_RUNTIME_ERROR;
  }
  if (!find_exact_devmode(target, &devmode)) {
    (void)write_output(
        stderr, L"Error: the selected driver mode disappeared before apply\n");
    return QRES_EXIT_RUNTIME_ERROR;
  }

  result = ChangeDisplaySettingsExW(NULL, &devmode, NULL, CDS_TEST, NULL);
  if (!check_display_change(L"display-mode test", result)) {
    return QRES_EXIT_RUNTIME_ERROR;
  }

  flags = options->persistence == PERSISTENCE_REGISTRY ? CDS_UPDATEREGISTRY : 0;
  result = ChangeDisplaySettingsExW(NULL, &devmode, NULL, flags, NULL);
  if (!check_display_change(L"display-mode apply", result)) {
    return QRES_EXIT_RUNTIME_ERROR;
  }
  if (!read_current_mode(&actual)) {
    return QRES_EXIT_RUNTIME_ERROR;
  }
  if (!display_modes_equal(actual, target)) {
    (void)write_output(
        stderr, L"Error: display mode after apply does not match the target\n");
    (void)write_output(stderr, L"Target: ");
    (void)print_mode(stderr, target);
    (void)write_output(stderr, L"\nActual: ");
    (void)print_mode(stderr, actual);
    (void)write_output(stderr, L"\n");
    return QRES_EXIT_RUNTIME_ERROR;
  }

  return write_output(stdout, L"Changed to ") && print_mode(stdout, actual) &&
                 write_output(stdout,
                              options->persistence == PERSISTENCE_REGISTRY
                                  ? L" (saved to Windows display settings)\n"
                                  : L" (dynamic)\n")
             ? QRES_EXIT_OK
             : QRES_EXIT_RUNTIME_ERROR;
}

int wmain(int argc, wchar_t *argv[]) {
  Options options;
  ParseError error;

  if (!parse_options(argc - 1, argv + 1, &options, &error)) {
    (void)write_output(stderr, L"Argument error: %ls\n\n%ls", error.message,
                       USAGE);
    return QRES_EXIT_ARGUMENT_ERROR;
  }

  switch (options.action) {
  case ACTION_HELP:
    return write_output(stdout, L"%ls", USAGE) ? QRES_EXIT_OK
                                               : QRES_EXIT_RUNTIME_ERROR;
  case ACTION_VERSION:
    return write_output(stdout, L"QRes C refactor\n") ? QRES_EXIT_OK
                                                      : QRES_EXIT_RUNTIME_ERROR;
  case ACTION_CURRENT:
    return show_current_mode();
  case ACTION_LIST:
    return list_display_modes();
  case ACTION_SET:
    return apply_display_mode(&options);
  case ACTION_NONE:
  default:
    (void)write_output(stderr, L"Error: internal action state is invalid\n");
    return QRES_EXIT_RUNTIME_ERROR;
  }
}

#else

#define CHECK(condition)                                                       \
  do {                                                                         \
    if (!(condition)) {                                                        \
      (void)write_output(stderr, L"Test failure at line %d: %hs\n", __LINE__,  \
                         #condition);                                          \
      return QRES_EXIT_RUNTIME_ERROR;                                          \
    }                                                                          \
  } while (0)

static int run_parser_tests(void) {
  Options options;
  ParseError error;
  wchar_t *complete[] = {L"--persist", L"--refresh=240", L"--height",
                         L"1080",      L"--width=1440",  L"--bits",
                         L"32"};
  wchar_t *missing_height[] = {L"--width", L"1440"};
  wchar_t *duplicate[] = {L"--refresh=120", L"--refresh=144"};
  wchar_t *conflict[] = {L"--current", L"--list"};
  wchar_t *invalid[] = {L"--refresh", L"0"};

  CHECK(parse_options(0, NULL, &options, &error));
  CHECK(options.action == ACTION_HELP);

  CHECK(parse_options((int)_countof(complete), complete, &options, &error));
  CHECK(options.action == ACTION_SET);
  CHECK(options.persistence == PERSISTENCE_REGISTRY);
  CHECK(options.width == 1440);
  CHECK(options.height == 1080);
  CHECK(options.bits_per_pixel == 32);
  CHECK(options.refresh_hz == 240);

  CHECK(!parse_options((int)_countof(missing_height), missing_height, &options,
                       &error));
  CHECK(wcsstr(error.message, L"provided together") != NULL);

  CHECK(!parse_options((int)_countof(duplicate), duplicate, &options, &error));
  CHECK(wcsstr(error.message, L"repeated option") != NULL);

  CHECK(!parse_options((int)_countof(conflict), conflict, &options, &error));
  CHECK(wcsstr(error.message, L"conflicting") != NULL);

  CHECK(!parse_options((int)_countof(invalid), invalid, &options, &error));
  CHECK(wcsstr(error.message, L"range") != NULL);
  return QRES_EXIT_OK;
}

static int run_mode_resolution_tests(void) {
  Options options;
  ParseError error;
  DisplayMode current = {1920, 1080, 32, 144};
  DisplayMode available[] = {{1440, 1080, 32, 144}, {1920, 1080, 32, 144}};
  DisplayMode target;

  ZeroMemory(&options, sizeof(options));
  options.action = ACTION_SET;
  options.width_seen = true;
  options.height_seen = true;
  options.width = 1440;
  options.height = 1080;

  CHECK(resolve_target_mode(&options, current, available, _countof(available),
                            &target, &error));
  CHECK(display_modes_equal(target, available[0]));
  CHECK(target.bits_per_pixel == current.bits_per_pixel);
  CHECK(target.refresh_hz == current.refresh_hz);

  options.refresh_seen = true;
  options.refresh_hz = 240;
  CHECK(!resolve_target_mode(&options, current, available, _countof(available),
                             &target, &error));
  CHECK(wcsstr(error.message, L"does not publish exact mode") != NULL);
  return QRES_EXIT_OK;
}

int main(void) {
  if (run_parser_tests() != QRES_EXIT_OK ||
      run_mode_resolution_tests() != QRES_EXIT_OK) {
    return QRES_EXIT_RUNTIME_ERROR;
  }
  return write_output(stdout, L"QRes C tests passed\n")
             ? QRES_EXIT_OK
             : QRES_EXIT_RUNTIME_ERROR;
}

#undef CHECK

#endif
