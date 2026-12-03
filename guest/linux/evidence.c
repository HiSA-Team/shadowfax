// Print a CoVE evidence blob (CBOR), e.g. the tsm_reports outblob.
//
//   evidence /sys/kernel/config/tsm/report/r0/outblob
//   evidence < evidence.cbor
//
// Linux userspace port of guest/bare-metal/attestation.c: the CBOR parser is
// the same; only the output helpers use stdio instead of the SBI console.
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>

// -----------------------------------------------------------------------------
// Output helpers
// -----------------------------------------------------------------------------
static void print_str(const char *s) { fputs(s, stdout); }
static void print_uint(unsigned long val) { printf("%lu", val); }
static void putch(char c) { putchar(c); }

static void print_hex(const uint8_t *buf, size_t len) {
    for (size_t i = 0; i < len; i++) {
        printf("%02X", buf[i]);
        if (i < len - 1 && (i + 1) % 16 == 0) print_str("\n        ");
        else if (i < len - 1) putch(' ');
    }
    print_str("\n");
}

// -----------------------------------------------------------------------------
// Minimal CBOR Parser (from guest/bare-metal/attestation.c)
// -----------------------------------------------------------------------------
#define CBOR_MT_UINT    0
#define CBOR_MT_NINT    1
#define CBOR_MT_BSTR    2
#define CBOR_MT_TSTR    3
#define CBOR_MT_ARRAY   4
#define CBOR_MT_MAP     5
#define CBOR_MT_TAG     6
#define CBOR_MT_SIMPLE  7

#define CBOR_SV_NULL    22

#define CBOR_TAG_COSE_SIGN1 18

static void debug_cursor(const char *label, uint8_t *curr, size_t lookahead) {
    print_str("    DEBUG ["); print_str(label); print_str("]: ");
    print_hex(curr, lookahead);
}

// Reads the header, returns the major type and the argument (value or length).
// Updates the cursor. Returns 0 on success, -1 on bounds check error.
static int cbor_read_head(uint8_t **cursor, uint8_t *end, uint8_t *major_type, uint64_t *val) {
    if (*cursor >= end) return -1;

    uint8_t byte = **cursor;
    *cursor += 1;

    *major_type = (byte >> 5) & 0x07;
    uint8_t info = byte & 0x1F;

    if (info < 24) {
        *val = info;
    } else if (info == 24) {
        if (*cursor + 1 > end) return -1;
        *val = **cursor;
        *cursor += 1;
    } else if (info == 25) {
        if (*cursor + 2 > end) return -1;
        *val = ((uint64_t)(*cursor)[0] << 8) | (*cursor)[1];
        *cursor += 2;
    } else if (info == 26) {
        if (*cursor + 4 > end) return -1;
        *val = 0;
        for (int i = 0; i < 4; i++) *val = (*val << 8) | (*cursor)[i];
        *cursor += 4;
    } else if (info == 27) {
        if (*cursor + 8 > end) return -1;
        *val = 0;
        for (int i = 0; i < 8; i++) *val = (*val << 8) | (*cursor)[i];
        *cursor += 8;
    } else {
        return -1;
    }
    return 0;
}

// Skips a single CBOR item (recursive)
static int cbor_skip(uint8_t **cursor, uint8_t *end) {
    uint8_t mt;
    uint64_t val;
    if (cbor_read_head(cursor, end, &mt, &val) != 0) return -1;

    switch (mt) {
        case CBOR_MT_UINT:
        case CBOR_MT_NINT:
            break;
        case CBOR_MT_BSTR:
        case CBOR_MT_TSTR:
            if (*cursor + val > end) return -1;
            *cursor += val;
            break;
        case CBOR_MT_ARRAY:
            for (uint64_t i = 0; i < val; i++)
                if (cbor_skip(cursor, end) != 0) return -1;
            break;
        case CBOR_MT_MAP:
            for (uint64_t i = 0; i < val * 2; i++)
                if (cbor_skip(cursor, end) != 0) return -1;
            break;
        case CBOR_MT_TAG:
            if (cbor_skip(cursor, end) != 0) return -1;
            break;
        default:
            return -1;
    }
    return 0;
}

static void parse_and_print_evidence(uint8_t *data, size_t len) {
    uint8_t *curr = data;
    uint8_t *end = data + len;
    uint8_t mt;
    uint64_t val;

    print_str("Parsing Evidence CBOR...\n");

    // 1. Evidence Envelope: { 266: { "platform": ..., "tsm": ..., "tvm": ... } }
    if (cbor_read_head(&curr, end, &mt, &val) != 0) {
        print_str("Err: Stream Empty\n"); return;
    }
    if (mt != CBOR_MT_MAP || val != 1) {
        print_str("Error: Expected Evidence Map(1), got MT=");
        print_uint(mt); print_str(" Len="); print_uint(val); print_str("\n");
        return;
    }
    if (cbor_read_head(&curr, end, &mt, &val) != 0 || mt != CBOR_MT_UINT || val != 266 ||
        cbor_read_head(&curr, end, &mt, &val) != 0 || mt != CBOR_MT_MAP || val != 3) {
        print_str("Error: Invalid CoVE submodule map\n");
        return;
    }

    for (int i = 0; i < 3; i++) {
        uint64_t name_len;
        if (cbor_read_head(&curr, end, &mt, &name_len) != 0 || mt != CBOR_MT_TSTR ||
            curr + name_len > end) {
            print_str("Error: Invalid submodule name\n");
            return;
        }
        print_str("  --------------------------------------------------\n");
        print_str("  Layer: ");
        for (uint64_t j = 0; j < name_len; j++) putch((char)curr[j]);
        curr += name_len;
        print_str("\n");

        uint8_t *item_start = curr;
        if (cbor_read_head(&curr, end, &mt, &val) != 0) {
            print_str("    Err: Unexpected End\n");
            return;
        }

        // A. Tags (e.g. Tag 18 for COSE_Sign1), optional.
        while (mt == CBOR_MT_TAG) {
            print_str("    [Info] Tag: "); print_uint(val);
            if (val == CBOR_TAG_COSE_SIGN1) print_str(" (COSE_Sign1)");
            print_str("\n");
            if (cbor_read_head(&curr, end, &mt, &val) != 0) return;
        }

        // B. COSE_Sign1 is Array(4)
        if (mt != CBOR_MT_ARRAY || val != 4) {
            print_str("    ERROR: Expected COSE Array(4). Got MT=");
            print_uint(mt); print_str(" Val="); print_uint(val); print_str("\n");
            debug_cursor("BAD BYTES", item_start, end - item_start < 16 ? end - item_start : 16);
            return;
        }

        // --- FIELD 1: PROTECTED HEADERS (BSTR) ---
        if (cbor_read_head(&curr, end, &mt, &val) != 0 || mt != CBOR_MT_BSTR) {
            print_str("    Err: Protected Header must be BSTR. Got MT="); print_uint(mt); print_str("\n");
            return;
        }
        curr += val;

        // --- FIELD 2: UNPROTECTED HEADERS (Map) ---
        if (cbor_read_head(&curr, end, &mt, &val) != 0 || mt != CBOR_MT_MAP) {
            print_str("    Err: Unprotected Header must be MAP. Got MT="); print_uint(mt); print_str("\n");
            return;
        }
        for (uint64_t k = 0; k < val * 2; k++) cbor_skip(&curr, end);

        // --- FIELD 3: PAYLOAD (BSTR or NULL) ---
        if (cbor_read_head(&curr, end, &mt, &val) != 0) return;
        if (mt == CBOR_MT_SIMPLE && val == CBOR_SV_NULL) {
            print_str("    Payload: [NULL] (Detached content)\n");
        } else if (mt == CBOR_MT_BSTR) {
            print_str("    Payload: "); print_uint(val); print_str(" bytes\n");
            if (curr + val > end) { print_str("    Err: Buffer Overflow\n"); return; }
            if (i == 2 && val > 0) {
                print_str("    Preview: ");
                print_hex(curr, val > 16 ? 16 : val);
            }
            curr += val;
        } else {
            print_str("    Err: Payload must be BSTR or NULL. Got MT="); print_uint(mt); print_str("\n");
            return;
        }

        // --- FIELD 4: SIGNATURE (BSTR) ---
        if (cbor_read_head(&curr, end, &mt, &val) != 0 || mt != CBOR_MT_BSTR) {
            print_str("    Err: Signature must be BSTR. Got MT="); print_uint(mt); print_str("\n");
            return;
        }
        print_str("    Signature: "); print_uint(val); print_str(" bytes\n");
        curr += val;
    }
    print_str("  --------------------------------------------------\n");
}

int main(int argc, char **argv) {
    // The TSM writes at most one 4 KiB page; leave room for anything bigger.
    static uint8_t buf[65536];
    FILE *f = stdin;
    size_t len;

    if (argc > 2) {
        fprintf(stderr, "usage: %s [evidence-file]\n", argv[0]);
        return 2;
    }
    if (argc == 2 && !(f = fopen(argv[1], "rb"))) {
        perror(argv[1]);
        return 1;
    }

    len = fread(buf, 1, sizeof(buf), f);
    if (ferror(f)) {
        perror("read");
        return 1;
    }
    if (len == 0) {
        fprintf(stderr, "no evidence\n");
        return 1;
    }

    printf("Total Size: %zu bytes.\n", len);
    parse_and_print_evidence(buf, len);
    print_str("Raw Dump:\n");
    print_hex(buf, len);
    return 0;
}
