/* This software includes OpenSSL 1.0.2u, OpenSSL and SSLeay licenses apply.
 * Client-facing SSLv3 export suites only. All calls MUST be serialized by Rust.
 * Never pass pointers/objects between this library and modern OpenSSL. */
#include <openssl/ssl.h>
#include <openssl/err.h>
#include <openssl/rsa.h>
#include <openssl/rand.h>
#include <openssl/x509.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>

struct rw40_conn { SSL_CTX *ctx; SSL *ssl; BIO *incoming; BIO *outgoing; };
static int initialized = 0;
static RSA *ephemeral = NULL;

static int init(void) {
    BIGNUM *e;
    if (initialized) return ephemeral != NULL;
    initialized = 1;
    SSL_library_init(); SSL_load_error_strings();
    if (RAND_poll() != 1 || RAND_status() != 1) return 0;
    e = BN_new(); ephemeral = RSA_new();
    if (!e || !ephemeral || !BN_set_word(e, RSA_F4) || !RSA_generate_key_ex(ephemeral, 512, e, NULL)) {
        if (ephemeral) RSA_free(ephemeral); ephemeral = NULL;
    }
    if (e) BN_free(e);
    return ephemeral != NULL;
}
void rw40_free(struct rw40_conn *c) {
    if (!c) return;
    if (c->ssl) SSL_free(c->ssl); /* owns BIOs */
    else { if (c->incoming) BIO_free(c->incoming); if (c->outgoing) BIO_free(c->outgoing); }
    if (c->ctx) SSL_CTX_free(c->ctx);
    free(c);
}
struct rw40_conn *rw40_new(const unsigned char *cert, int certlen, const unsigned char *key, int keylen) {
    X509 *x = NULL; EVP_PKEY *p = NULL; struct rw40_conn *c = NULL;
    const unsigned char *cp=cert,*kp=key;
    ERR_clear_error();
    if (!init()) return NULL;
    c = calloc(1,sizeof(*c)); if (!c) return NULL;
    c->ctx = SSL_CTX_new(SSLv23_server_method()); if (!c->ctx) goto fail;
    SSL_CTX_set_options(c->ctx, SSL_OP_NO_SSLv2|SSL_OP_NO_TLSv1|SSL_OP_NO_TLSv1_1|SSL_OP_NO_TLSv1_2|SSL_OP_NO_COMPRESSION|SSL_OP_NO_TICKET);
    SSL_CTX_set_session_cache_mode(c->ctx, SSL_SESS_CACHE_OFF);
    if (!SSL_CTX_set_cipher_list(c->ctx, "EXP-RC4-MD5:EXP-RC2-CBC-MD5:EXP-DES-CBC-SHA")) goto fail;
    x=d2i_X509(NULL,&cp,certlen); p=d2i_AutoPrivateKey(NULL,&kp,keylen);
    if (!x || !p || SSL_CTX_use_certificate(c->ctx,x)!=1 || SSL_CTX_use_PrivateKey(c->ctx,p)!=1 || SSL_CTX_check_private_key(c->ctx)!=1 || SSL_CTX_set_tmp_rsa(c->ctx,ephemeral)!=1) goto fail;
    X509_free(x); x=NULL; EVP_PKEY_free(p); p=NULL;
    c->ssl=SSL_new(c->ctx); if (!c->ssl) goto fail;
    c->incoming=BIO_new(BIO_s_mem()); c->outgoing=BIO_new(BIO_s_mem());
    if (!c->incoming || !c->outgoing) {
        if (c->incoming) BIO_free(c->incoming);
        if (c->outgoing) BIO_free(c->outgoing);
        c->incoming = c->outgoing = NULL;
        goto fail;
    }
    BIO_set_mem_eof_return(c->incoming,-1); BIO_set_mem_eof_return(c->outgoing,-1);
    SSL_set_bio(c->ssl,c->incoming,c->outgoing); SSL_set_accept_state(c->ssl);
    return c;
fail:
    if (x) X509_free(x); if (p) EVP_PKEY_free(p); rw40_free(c); return NULL;
}
/* Return >0 for success, 0 for WANT_READ/WRITE, -1 for fatal, -2 for close. */
static int status(SSL *s,int r) { int e; if (r>0) return r; e=SSL_get_error(s,r); if(e==SSL_ERROR_WANT_READ||e==SSL_ERROR_WANT_WRITE) return 0; if(e==SSL_ERROR_ZERO_RETURN) return -2; return -1; }
int rw40_accept(struct rw40_conn *c) { int r; ERR_clear_error(); r=SSL_accept(c->ssl); return status(c->ssl,r); }
int rw40_input(struct rw40_conn *c,const unsigned char *p,int n) { return BIO_write(c->incoming,p,n); }
int rw40_output(struct rw40_conn *c,unsigned char *p,int n) { int r=BIO_read(c->outgoing,p,n); return r>0?r:0; }
int rw40_read(struct rw40_conn *c,unsigned char *p,int n) { int r; ERR_clear_error(); r=SSL_read(c->ssl,p,n); return status(c->ssl,r); }
int rw40_write(struct rw40_conn *c,const unsigned char *p,int n) { int r; ERR_clear_error(); r=SSL_write(c->ssl,p,n); return status(c->ssl,r); }
const char *rw40_cipher(struct rw40_conn *c) { return SSL_get_cipher_name(c->ssl); }
void rw40_error(char *buf, int len) { unsigned long e=ERR_get_error(); if(e) ERR_error_string_n(e,buf,(size_t)len); else snprintf(buf,(size_t)len,"legacy SSL protocol or I/O error"); }
