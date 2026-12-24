/* Reads copied files or an image from a macOS pasteboard. AppKit takes long to load and most runs
 * never paste an image, so it loads here and not at launch. */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum { NOTHING, FILES, IMAGE, FAILED };

struct clip {
  int32_t kind;
  size_t len;
  uint8_t *data; /* paths with a NUL after each, a PNG file, or the text of an error */
};

static void put(struct clip *c, const void *p, size_t n) {
  uint8_t *d = realloc(c->data, c->len + n);
  if (!d) return;
  memcpy(d + c->len, p, n);
  c->data = d;
  c->len += n;
}

static struct clip *failed(struct clip *c, const char *why) {
  c->kind = FAILED;
  c->len = 0;
  put(c, why, strlen(why));
  return c;
}

#ifdef __APPLE__
#include <dlfcn.h>
#include <objc/message.h>
#include <objc/runtime.h>

typedef void *obj;
#define SEND(type, ...) ((type(*)(__VA_ARGS__))send)

/* `board` is the name of a pasteboard. */
struct clip *kb_read(const char *board) {
  struct clip *c = calloc(1, sizeof *c);
  if (!c) return NULL;
  void *kit = dlopen("/System/Library/Frameworks/AppKit.framework/AppKit", RTLD_LAZY);
  void *objc = dlopen("/usr/lib/libobjc.A.dylib", RTLD_LAZY);
  if (!kit || !objc) return failed(c, "AppKit did not load");
  void *send = dlsym(objc, "objc_msgSend");
  obj (*class)(const char *) = (obj(*)(const char *))dlsym(objc, "objc_getClass");
  SEL (*sel)(const char *) = (SEL(*)(const char *))dlsym(objc, "sel_registerName");
  obj *files_only = dlsym(kit, "NSPasteboardURLReadingFileURLsOnlyKey");
  obj *tiff = dlsym(kit, "NSPasteboardTypeTIFF");
  if (!send || !class || !sel || !files_only || !tiff) return failed(c, "AppKit has no pasteboard");
  obj pool = SEND(obj, obj, SEL)(SEND(obj, obj, SEL)(class("NSAutoreleasePool"), sel("alloc")), sel("init"));
  obj name = SEND(obj, obj, SEL, const char *)(class("NSString"), sel("stringWithUTF8String:"), board);
  obj pasteboard = SEND(obj, obj, SEL, obj)(class("NSPasteboard"), sel("pasteboardWithName:"), name);
  obj kinds = SEND(obj, obj, SEL, obj)(class("NSArray"), sel("arrayWithObject:"), class("NSURL"));
  obj yes = SEND(obj, obj, SEL, signed char)(class("NSNumber"), sel("numberWithBool:"), 1);
  obj options = SEND(obj, obj, SEL, obj, obj)(class("NSDictionary"), sel("dictionaryWithObject:forKey:"), yes, *files_only);
  obj urls = SEND(obj, obj, SEL, obj, obj)(pasteboard, sel("readObjectsForClasses:options:"), kinds, options);
  unsigned long count = urls ? SEND(unsigned long, obj, SEL)(urls, sel("count")) : 0;
  for (unsigned long i = 0; i < count; i++) {
    obj url = SEND(obj, obj, SEL, unsigned long)(urls, sel("objectAtIndex:"), i);
    obj path = SEND(obj, obj, SEL)(url, sel("path"));
    const char *text = path ? SEND(const char *, obj, SEL)(path, sel("UTF8String")) : NULL;
    if (text) put(c, text, strlen(text) + 1);
  }
  if (c->len) {
    c->kind = FILES;
  } else {
    /* The pasteboard makes a TIFF from any image. A bitmap turns it into PNG and keeps its pixels. */
    obj data = SEND(obj, obj, SEL, obj)(pasteboard, sel("dataForType:"), *tiff);
    if (data) {
      obj bitmap = SEND(obj, obj, SEL, obj)(class("NSBitmapImageRep"), sel("imageRepWithData:"), data);
      obj none = SEND(obj, obj, SEL)(class("NSDictionary"), sel("dictionary"));
      obj png = bitmap ? SEND(obj, obj, SEL, unsigned long, obj)(bitmap, sel("representationUsingType:properties:"), 4, none) : NULL;
      if (png) {
        c->kind = IMAGE;
        put(c, SEND(const void *, obj, SEL)(png, sel("bytes")), SEND(unsigned long, obj, SEL)(png, sel("length")));
      } else {
        failed(c, "The image or the text that was about the be transferred to/from the clipboard could not be converted to the appropriate format.");
      }
    }
  }
  SEND(void, obj, SEL)(pool, sel("release"));
  return c;
}
#else
struct clip *kb_read(const char *board) {
  (void)board;
  struct clip *c = calloc(1, sizeof *c);
  return c ? failed(c, "The selected clipboard is not supported with the current system configuration.") : NULL;
}
#endif

int32_t kb_kind(const struct clip *c) { return c->kind; }
size_t kb_len(const struct clip *c) { return c->len; }
void kb_copy(const struct clip *c, uint8_t *out, size_t n) { if (n) memcpy(out, c->data, n < c->len ? n : c->len); }

void kb_free(struct clip *c) {
  free(c->data);
  free(c);
}
