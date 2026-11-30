use rucl_vm::Vm;

#[test]
fn native_cffi_loads_sqlite3_zlib_libc_libm_and_calls_c_abi() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"
            (progn
              ;; 1. libc / libm via define-foreign-library + foreign-symbol-pointer + defcfun + foreign-funcall
              (cffi:define-foreign-library libsqlite3
                (:darwin (:or "/usr/lib/libsqlite3.dylib" "libsqlite3.dylib" "libsqlite3"))
                (:unix (:or "libsqlite3.so.0" "libsqlite3.so" "libsqlite3"))
                (t (:default "libsqlite3")))
              (cffi:use-foreign-library libsqlite3)

              (cffi:define-foreign-library libz
                (:darwin (:or "/usr/lib/libz.dylib" "libz.dylib" "libz"))
                (:unix (:or "libz.so.1" "libz.so" "libz"))
                (t (:default "libz")))
              (cffi:use-foreign-library libz)

              (cffi:defcfun ("sqlite3_libversion" sqlite3-libversion) :string)
              (cffi:defcfun ("sqlite3_open" sqlite3-open) :int
                (filename :string)
                (ppdb :pointer))
              (cffi:defcfun ("sqlite3_exec" sqlite3-exec) :int
                (db :pointer)
                (sql :string)
                (callback :pointer)
                (arg :pointer)
                (errmsg :pointer))
              (cffi:defcfun ("sqlite3_changes" sqlite3-changes) :int
                (db :pointer))
              (cffi:defcfun ("sqlite3_close" sqlite3-close) :int
                (db :pointer))

              (cffi:defcfun ("zlibVersion" zlib-version) :string)

              (let* ((atoi-ptr (cffi:foreign-symbol-pointer "atoi"))
                     (atoi-val (cffi:foreign-funcall "atoi" :string "42" :int))
                     (hyp-val (cffi:foreign-funcall "hypot" :double 3.0d0 :double 4.0d0 :double))
                     (zver (zlib-version))
                     (crc-hello (cffi:foreign-funcall "crc32" :ulong 0 :string "hello" :uint 5 :ulong))
                     (sver (sqlite3-libversion))
                     (db-res nil))
                (cffi:with-foreign-object (db-pp :pointer)
                  (let* ((rc-open (sqlite3-open ":memory:" db-pp))
                         (db (cffi:mem-ref db-pp :pointer))
                         (rc-exec (sqlite3-exec db
                                                "CREATE TABLE t(x INT); INSERT INTO t VALUES (10),(20),(30);"
                                                0 0 0))
                         (changes (sqlite3-changes db))
                         (rc-close (sqlite3-close db)))
                    (setf db-res (list rc-open (not (zerop db)) rc-exec changes rc-close))))
                (list (and atoi-ptr (not (zerop atoi-ptr)))
                      atoi-val
                      (= hyp-val 5.0d0)
                      (and (stringp zver) (> (length zver) 0))
                      crc-hello
                      (and (stringp sver) (string= (subseq sver 0 2) "3."))
                      db-res)))
            "#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(T 42 T T 907060870 T (0 T 0 3 0))"
    );
}
