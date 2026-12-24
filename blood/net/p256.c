/* ECDSA P-256 with SHA-256 from the platform's library: Security on macOS and libcrypto elsewhere.
 * A key is 96 bytes: x, y and the private number d, each 32 bytes with the highest byte first. A
 * signature is r and s in the same form. The libraries are loaded at the first use, because most
 * runs never sign anything. */
#include <dlfcn.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#ifdef __APPLE__
#include <Security/Security.h>

struct sec {
  __typeof__(CFDictionaryCreate) *dict;
  __typeof__(CFNumberCreate) *number;
  __typeof__(CFDataCreate) *data;
  __typeof__(CFDataGetBytePtr) *data_ptr;
  __typeof__(CFDataGetLength) *data_len;
  __typeof__(CFRelease) *release;
  __typeof__(SecKeyCreateRandomKey) *random_key;
  __typeof__(SecKeyCopyExternalRepresentation) *export_key;
  __typeof__(SecKeyCreateWithData) *import_key;
  __typeof__(SecKeyCreateSignature) *sign;
  __typeof__(SecKeyVerifySignature) *verify;
  const void *type, *ec, *bits, *class, *private, *public;
  SecKeyAlgorithm algorithm;
  const CFDictionaryKeyCallBacks *keys;
  const CFDictionaryValueCallBacks *values;
};

static int load(struct sec *s) {
  void *cf = dlopen("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation", RTLD_LAZY);
  void *sec = dlopen("/System/Library/Frameworks/Security.framework/Security", RTLD_LAZY);
  if (!cf || !sec) return 0;
  s->dict = dlsym(cf, "CFDictionaryCreate");
  s->number = dlsym(cf, "CFNumberCreate");
  s->data = dlsym(cf, "CFDataCreate");
  s->data_ptr = dlsym(cf, "CFDataGetBytePtr");
  s->data_len = dlsym(cf, "CFDataGetLength");
  s->release = dlsym(cf, "CFRelease");
  s->keys = dlsym(cf, "kCFTypeDictionaryKeyCallBacks");
  s->values = dlsym(cf, "kCFTypeDictionaryValueCallBacks");
  s->random_key = dlsym(sec, "SecKeyCreateRandomKey");
  s->export_key = dlsym(sec, "SecKeyCopyExternalRepresentation");
  s->import_key = dlsym(sec, "SecKeyCreateWithData");
  s->sign = dlsym(sec, "SecKeyCreateSignature");
  s->verify = dlsym(sec, "SecKeyVerifySignature");
  const void **names[] = {&s->type, &s->ec, &s->bits, &s->class, &s->private, &s->public, (const void **)&s->algorithm};
  const char *symbols[] = {"kSecAttrKeyType", "kSecAttrKeyTypeECSECPrimeRandom", "kSecAttrKeySizeInBits",
                           "kSecAttrKeyClass", "kSecAttrKeyClassPrivate", "kSecAttrKeyClassPublic",
                           "kSecKeyAlgorithmECDSASignatureMessageX962SHA256"};
  for (size_t i = 0; i < sizeof symbols / sizeof *symbols; i++) {
    const void *const *at = dlsym(sec, symbols[i]);
    if (!at) return 0;
    *names[i] = *at;
  }
  return s->dict && s->number && s->data && s->data_ptr && s->data_len && s->release && s->keys && s->values
      && s->random_key && s->export_key && s->import_key && s->sign && s->verify;
}

/* The attributes of a P-256 key. Without a class they ask for a new key pair. */
static CFDictionaryRef attributes(struct sec *s, const void *class) {
  int32_t bits = 256;
  CFNumberRef n = s->number(NULL, kCFNumberSInt32Type, &bits);
  const void *keys[] = {s->type, s->bits, s->class}, *values[] = {s->ec, n, class};
  CFDictionaryRef d = s->dict(NULL, keys, values, class ? 3 : 2, s->keys, s->values);
  s->release(n);
  return d;
}

static SecKeyRef import_key(struct sec *s, const uint8_t *key, size_t n, const void *class) {
  uint8_t raw[97] = {4};
  memcpy(raw + 1, key, n);
  CFDataRef data = s->data(NULL, raw, (CFIndex)n + 1);
  memset_s(raw, sizeof raw, 0, sizeof raw);
  CFDictionaryRef attrs = attributes(s, class);
  SecKeyRef out = s->import_key(data, attrs, NULL);
  s->release(data);
  s->release(attrs);
  return out;
}

/* Copies one DER INTEGER of at most 32 bytes, right-aligned. Answers what follows it. */
static const uint8_t *der_integer(const uint8_t *p, const uint8_t *end, uint8_t out[32]) {
  if (!p || end - p < 2 || p[0] != 2 || p[1] == 0 || p[1] > 33 || end - p < 2 + p[1]) return NULL;
  size_t n = p[1];
  const uint8_t *from = p + 2;
  if (n == 33) {
    if (*from) return NULL;
    from++;
    n--;
  }
  memset(out, 0, 32 - n);
  memcpy(out + 32 - n, from, n);
  return p + 2 + p[1];
}

int32_t kc_p256_generate(uint8_t *out, size_t n) {
  struct sec s;
  if (n != 96 || !load(&s)) return 0;
  CFDictionaryRef attrs = attributes(&s, NULL);
  SecKeyRef key = s.random_key(attrs, NULL);
  s.release(attrs);
  if (!key) return 0;
  CFDataRef raw = s.export_key(key, NULL);
  s.release(key);
  int ok = raw && s.data_len(raw) == 97 && s.data_ptr(raw)[0] == 4;
  if (ok) memcpy(out, s.data_ptr(raw) + 1, 96);
  if (raw) s.release(raw);
  return ok;
}

int32_t kc_p256_sign(const uint8_t *key, size_t key_len, const uint8_t *text, size_t text_len, uint8_t *sig, size_t sig_len) {
  struct sec s;
  if (key_len != 96 || sig_len != 64 || !load(&s)) return 0;
  SecKeyRef secret = import_key(&s, key, 96, s.private), public = import_key(&s, key, 64, s.public);
  CFDataRef message = s.data(NULL, text, (CFIndex)text_len), der = NULL;
  int ok = 0;
  if (secret && public && message) der = s.sign(secret, s.algorithm, message, NULL);
  /* The check finds a private number that does not belong to the public point. */
  if (der && s.verify(public, s.algorithm, message, der, NULL)) {
    const uint8_t *p = s.data_ptr(der), *end = p + s.data_len(der);
    if (end - p > 2 && p[0] == 0x30 && p[1] == end - p - 2) {
      p = der_integer(der_integer(p + 2, end, sig), end, sig + 32);
      ok = p == end;
    }
  }
  if (der) s.release(der);
  if (message) s.release(message);
  if (secret) s.release(secret);
  if (public) s.release(public);
  return ok;
}

#else

/* These functions exist in OpenSSL 1.1 to 4 and in LibreSSL, so no header is needed. */
#define FUNCTIONS(F) \
  F(void *, EC_KEY_new_by_curve_name, (int)) \
  F(void, EC_KEY_free, (void *)) \
  F(int, EC_KEY_generate_key, (void *)) \
  F(int, EC_KEY_check_key, (const void *)) \
  F(const void *, EC_KEY_get0_private_key, (const void *)) \
  F(const void *, EC_KEY_get0_public_key, (const void *)) \
  F(const void *, EC_KEY_get0_group, (const void *)) \
  F(int, EC_KEY_set_private_key, (void *, const void *)) \
  F(int, EC_KEY_set_public_key_affine_coordinates, (void *, void *, void *)) \
  F(size_t, EC_POINT_point2oct, (const void *, const void *, int, uint8_t *, size_t, void *)) \
  F(void *, BN_bin2bn, (const uint8_t *, int, void *)) \
  F(int, BN_bn2binpad, (const void *, uint8_t *, int)) \
  F(void, BN_clear_free, (void *)) \
  F(uint8_t *, SHA256, (const uint8_t *, size_t, uint8_t *)) \
  F(void *, ECDSA_do_sign, (const uint8_t *, int, void *)) \
  F(void, ECDSA_SIG_get0, (const void *, const void **, const void **)) \
  F(void, ECDSA_SIG_free, (void *))

#define FIELD(type, name, args) type(*name) args;
struct crypto { FUNCTIONS(FIELD) };

#ifndef __GLIBC__
/* A static program for musl has OpenSSL inside, because libcurl needs it. */
#define DECLARE(type, name, args) extern type name args;
FUNCTIONS(DECLARE)
static int load(struct crypto *c) {
#define RESOLVE(type, name, args) c->name = name;
  FUNCTIONS(RESOLVE)
  return 1;
}
#else
static int load(struct crypto *c) {
  const char *names[] = {"libcrypto.so.3", "libcrypto.so.4", "libcrypto.so.1.1", "libcrypto.so"};
  void *lib = NULL;
  for (size_t i = 0; i < 4 && !lib; i++) lib = dlopen(names[i], RTLD_LAZY);
  if (!lib) return 0;
#define RESOLVE(type, name, args) if (!(c->name = (type(*) args)dlsym(lib, #name))) return 0;
  FUNCTIONS(RESOLVE)
  return 1;
}
#endif

int32_t kc_p256_generate(uint8_t *out, size_t n) {
  struct crypto c;
  uint8_t point[65];
  if (n != 96 || !load(&c)) return 0;
  void *key = c.EC_KEY_new_by_curve_name(415);
  int ok = key && c.EC_KEY_generate_key(key)
      && c.EC_POINT_point2oct(c.EC_KEY_get0_group(key), c.EC_KEY_get0_public_key(key), 4, point, 65, NULL) == 65
      && c.BN_bn2binpad(c.EC_KEY_get0_private_key(key), out + 64, 32) == 32;
  if (ok) memcpy(out, point + 1, 64);
  if (key) c.EC_KEY_free(key);
  return ok;
}

int32_t kc_p256_sign(const uint8_t *raw, size_t key_len, const uint8_t *text, size_t text_len, uint8_t *sig, size_t sig_len) {
  struct crypto c;
  uint8_t digest[32];
  const void *r, *s;
  if (key_len != 96 || sig_len != 64 || !load(&c)) return 0;
  void *key = c.EC_KEY_new_by_curve_name(415), *made = NULL;
  void *x = c.BN_bin2bn(raw, 32, NULL), *y = c.BN_bin2bn(raw + 32, 32, NULL), *d = c.BN_bin2bn(raw + 64, 32, NULL);
  int ok = key && x && y && d && c.EC_KEY_set_private_key(key, d) && c.EC_KEY_set_public_key_affine_coordinates(key, x, y)
      && c.EC_KEY_check_key(key) && c.SHA256(text, text_len, digest);
  if (ok) made = c.ECDSA_do_sign(digest, 32, key);
  if (made) c.ECDSA_SIG_get0(made, &r, &s);
  ok = made && c.BN_bn2binpad(r, sig, 32) == 32 && c.BN_bn2binpad(s, sig + 32, 32) == 32;
  if (made) c.ECDSA_SIG_free(made);
  c.BN_clear_free(x);
  c.BN_clear_free(y);
  c.BN_clear_free(d);
  if (key) c.EC_KEY_free(key);
  return ok;
}
#endif
