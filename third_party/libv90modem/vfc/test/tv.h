/* v90d/vfc tests: readers for the spec's test vectors (test/data, copied
 * from the spec's folder: vfc_tv14400.txt, vfc_data14400_p9.txt and _p7,
 * vfc_ref_ans2p9.s16, vfc_ref_ans1.s16; vfc_impl_spec.md section 11). Test
 * code: stdio and the heap are allowed here. */
#ifndef V90D_VFC_TV_H
#define V90D_VFC_TV_H
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <ctype.h>
#include "../vfc.h"

#ifndef VFC_DATA_DIR
#define VFC_DATA_DIR "test/data"
#endif

static inline FILE *tv_open(const char *name)
{
    char path[512];
    FILE *f;
    snprintf(path, sizeof path, "%s/%s", VFC_DATA_DIR, name);
    f = fopen(path, "rb");
    if (!f) { printf("  cannot open %s\n", path); exit(2); }
    return f;
}

/* the lines of vfc_tv14400.txt, one at a time (NULL at the end) */
static inline char *tv_line(FILE *f, char *buf, int n) { return fgets(buf, n, f); }

/* the bit string that follows the line starting with tag (B1, B2): the
 * indented lines of 0 and 1 after it; returns the count */
static inline int tv_bits(const char *tag, uint8_t *bits, int max)
{
    FILE *f = tv_open("vfc_tv14400.txt");
    char line[1024];
    int n = 0, in = 0;
    while (tv_line(f, line, sizeof line)) {
        if (!in) { in = strncmp(line, tag, strlen(tag)) == 0; continue; }
        if (line[0] != ' ' || !(line[2] == '0' || line[2] == '1')) break;
        { char *c; for (c = line; *c; c++) if ((*c == '0' || *c == '1') && n < max) bits[n++] = (uint8_t)(*c - '0'); }
    }
    fclose(f);
    return n;
}

/* the quadrant sequence of section C's line starting with tag (C1 .. C4) */
static inline int tv_quads(const char *tag, uint8_t *q, int max)
{
    FILE *f = tv_open("vfc_tv14400.txt");
    char line[1024];
    int n = 0, in = 0;
    while (tv_line(f, line, sizeof line)) {
        char *c = line;
        if (!in) { in = strncmp(line, tag, strlen(tag)) == 0; continue; }
        while (*c == ' ') c++;
        if (!isdigit((unsigned char)*c)) break;
        while (isdigit((unsigned char)*c)) c++;     /* the line's first symbol number */
        for (; *c; c++) if (*c >= '0' && *c <= '3' && n < max) q[n++] = (uint8_t)(*c - '0');
    }
    fclose(f);
    return n;
}

/* x y per line, '#' lines skipped */
static inline int tv_points(const char *name, vfc_pt_t *p, int max)
{
    FILE *f = tv_open(name);
    char line[256];
    int n = 0, x, y;
    while (fgets(line, sizeof line, f))
        if (line[0] != '#' && sscanf(line, "%d %d", &x, &y) == 2 && n < max) { p[n].x = (int8_t)x; p[n].y = (int8_t)y; n++; }
    fclose(f);
    return n;
}

/* int16 little-endian samples; returns the count (the buffer is malloc'd) */
static inline int tv_raw(const char *name, int16_t **out)
{
    FILE *f = tv_open(name);
    long len;
    int n, i;
    unsigned char *b;
    fseek(f, 0, SEEK_END); len = ftell(f); fseek(f, 0, SEEK_SET);
    n = (int)(len / 2);
    b = malloc((size_t)len); *out = malloc((size_t)n * sizeof **out);
    if (!b || !*out || fread(b, 1, (size_t)len, f) != (size_t)len) { printf("  cannot read %s\n", name); exit(2); }
    for (i = 0; i < n; i++) (*out)[i] = (int16_t)(uint16_t)(b[2 * i] | b[2 * i + 1] << 8);
    free(b); fclose(f);
    return n;
}

/* async 8N1 of the string s, LSB first, into bits from n; returns the new n */
static inline int tv_async(uint8_t *bits, int n, const char *s)
{
    for (; *s; s++) {
        int i;
        bits[n++] = 0;
        for (i = 0; i < 8; i++) bits[n++] = (uint8_t)(((unsigned char)*s >> i) & 1u);
        bits[n++] = 1;
    }
    return n;
}

/* a bit source over an array (v34_getbit_fn); past the end: ones */
typedef struct { const uint8_t *b; int n, i; } tv_src_t;
static inline int tv_get(void *u) { tv_src_t *s = u; return s->i < s->n ? s->b[s->i++] : (s->i++, 1); }

#endif
