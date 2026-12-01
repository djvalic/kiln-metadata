/* The C libraries Pillow and CPython use on the printer, called the way
 * they call them: zlib (deflate as Pillow's ZipEncode.c and CPython's
 * zlib.compress, inflate as Pillow's ZipDecode.c and zipfile) and libjpeg
 * (as Pillow's JpegDecode.c with its suspending source manager). The
 * library versions are the system's (on the printer: zlib 1.3.2 and
 * libjpeg 9, the same files Pillow links), so the bytes and pixels are
 * theirs. */
#include <setjmp.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <zlib.h>
#include <jpeglib.h>

/* ---- zlib ---------------------------------------------------------- */

void *kz_deflate_new(int level, int wbits, int memlevel, int strategy) {
	z_stream *z = calloc(1, sizeof(*z));
	if (!z)
		return NULL;
	if (deflateInit2(z, level, Z_DEFLATED, wbits, memlevel, strategy) != Z_OK) {
		free(z);
		return NULL;
	}
	return z;
}

/* One deflate() call; returns zlib's code, *in_used / *out_used: bytes
 * consumed and produced */
int kz_deflate(void *s, const unsigned char *in, unsigned in_len, unsigned *in_used,
	       unsigned char *out, unsigned out_len, unsigned *out_used, int flush) {
	z_stream *z = s;
	z->next_in = (unsigned char *)in;
	z->avail_in = in_len;
	z->next_out = out;
	z->avail_out = out_len;
	int r = deflate(z, flush);
	*in_used = in_len - z->avail_in;
	*out_used = out_len - z->avail_out;
	return r;
}

void kz_deflate_free(void *s) {
	deflateEnd(s);
	free(s);
}

void *kz_inflate_new(int wbits) {
	z_stream *z = calloc(1, sizeof(*z));
	if (!z)
		return NULL;
	if (inflateInit2(z, wbits) != Z_OK) {
		free(z);
		return NULL;
	}
	return z;
}

int kz_inflate(void *s, const unsigned char *in, unsigned in_len, unsigned *in_used,
	       unsigned char *out, unsigned out_len, unsigned *out_used, int flush) {
	z_stream *z = s;
	z->next_in = (unsigned char *)in;
	z->avail_in = in_len;
	z->next_out = out;
	z->avail_out = out_len;
	int r = inflate(z, flush);
	*in_used = in_len - z->avail_in;
	*out_used = out_len - z->avail_out;
	return r;
}

void kz_inflate_free(void *s) {
	inflateEnd(s);
	free(s);
}


/* ---- libjpeg ------------------------------------------------------- */

struct kj_err {
	struct jpeg_error_mgr pub;
	jmp_buf jb;
};

static void kj_error_exit(j_common_ptr c) {
	longjmp(((struct kj_err *)c->err)->jb, 1);
}

/* Pillow's output(): warnings are not printed */
static void kj_output(j_common_ptr c) {
	(void)c;
}

static void kj_init_source(j_decompress_ptr c) {
	(void)c;
}

/* all the data is in the buffer: more is a suspension, as in Pillow when
 * the file has no more */
static boolean kj_fill(j_decompress_ptr c) {
	(void)c;
	return FALSE;
}

static void kj_skip(j_decompress_ptr c, long n) {
	struct jpeg_source_mgr *s = c->src;
	if (n > (long)s->bytes_in_buffer) {
		s->next_input_byte += s->bytes_in_buffer;
		s->bytes_in_buffer = 0;
	} else if (n > 0) {
		s->next_input_byte += n;
		s->bytes_in_buffer -= n;
	}
}

static void kj_term(j_decompress_ptr c) {
	(void)c;
}

/* Decodes a JPEG as Pillow's JpegDecode.c does for rawmode "RGB" (gray
 * 0) or "L" (gray 1) with draft scale `scale` (1 for none): libjpeg's
 * default DCT method and fancy upsampling. *out: width * height *
 * components bytes (free with kj_free).
 * Returns 0, 1 (libjpeg error), 2 (suspended: truncated data). */
int kj_decode(const unsigned char *data, unsigned long len, int scale, int gray,
	      unsigned char **out, int *w, int *h, int *comps) {
	struct jpeg_decompress_struct ci;
	struct kj_err err;
	struct jpeg_source_mgr src;
	unsigned char *volatile buf = NULL;
	memset(&ci, 0, sizeof(ci));
	ci.err = jpeg_std_error(&err.pub);
	err.pub.error_exit = kj_error_exit;
	err.pub.output_message = kj_output;
	if (setjmp(err.jb)) {
		jpeg_destroy_decompress(&ci);
		free(buf);
		return 1;
	}
	jpeg_create_decompress(&ci);
	src.init_source = kj_init_source;
	src.fill_input_buffer = kj_fill;
	src.skip_input_data = kj_skip;
	src.resync_to_restart = jpeg_resync_to_restart;
	src.term_source = kj_term;
	src.next_input_byte = data;
	src.bytes_in_buffer = len;
	ci.src = &src;
	int ok;
	do {
		ok = jpeg_read_header(&ci, FALSE);
	} while (ok == JPEG_HEADER_TABLES_ONLY);
	if (ok == JPEG_SUSPENDED) {
		jpeg_destroy_decompress(&ci);
		return 2;
	}
	ci.out_color_space = gray ? JCS_GRAYSCALE : JCS_RGB;
	if (scale > 1) {
		ci.scale_num = 1;
		ci.scale_denom = scale;
	}
	if (!jpeg_start_decompress(&ci)) {
		jpeg_destroy_decompress(&ci);
		return 2;
	}
	size_t stride = (size_t)ci.output_width * ci.output_components;
	buf = malloc(stride * ci.output_height + 1);
	if (!buf) {
		jpeg_destroy_decompress(&ci);
		return 1;
	}
	while (ci.output_scanline < ci.output_height) {
		JSAMPROW row = buf + stride * ci.output_scanline;
		if (jpeg_read_scanlines(&ci, &row, 1) != 1) {
			jpeg_destroy_decompress(&ci);
			free(buf);
			return 2;
		}
	}
	/* a missing EOI after all the lines is not an error (Pillow) */
	(void)jpeg_finish_decompress(&ci);
	*w = ci.output_width;
	*h = ci.output_height;
	*comps = ci.output_components;
	jpeg_destroy_decompress(&ci);
	*out = buf;
	return 0;
}

void kj_free(unsigned char *p) {
	free(p);
}

unsigned long kz_crc32(unsigned long crc, const unsigned char *buf, unsigned len) {
	return crc32(crc, buf, len);
}
