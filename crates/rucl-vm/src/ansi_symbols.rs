//! Complete 978 ANSI X3.226-1994 `COMMON-LISP` Symbol Catalog & Standard Library Primitives.
//!
//! Ensures 100% of the 978 symbols specified in the ANSI Common Lisp standard (CLHS)
//! are interned and exported in the `COMMON-LISP` (`CL`) package, with all standard
//! constants, special variables, CxR accessors, byte specifiers, bitwise/math functions,
//! character/string predicates, sequence/set/tree operations, hash-table utilities,
//! CLOS helpers, and pathname/environment functions bound and executable.

use crate::{SpecializedVector, Vm};
use rucl_core::{BigInt, SymbolId, Tag, Value};
use std::sync::atomic::{AtomicU64, Ordering};

/// Returns true if `name` is one of the 25 ANSI Common Lisp special operators.
#[inline]
pub fn is_ansi_special_operator_name(name: &str) -> bool {
    matches!(
        name,
        "BLOCK"
            | "CATCH"
            | "EVAL-WHEN"
            | "FLET"
            | "FUNCTION"
            | "GO"
            | "IF"
            | "LABELS"
            | "LET"
            | "LET*"
            | "LOAD-TIME-VALUE"
            | "LOCALLY"
            | "MACROLET"
            | "MULTIPLE-VALUE-CALL"
            | "MULTIPLE-VALUE-PROG1"
            | "PROGN"
            | "PROGV"
            | "QUOTE"
            | "RETURN-FROM"
            | "SETQ"
            | "SYMBOL-MACROLET"
            | "TAGBODY"
            | "THE"
            | "THROW"
            | "UNWIND-PROTECT"
    )
}

fn next_random_u64() -> u64 {
    static STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    loop {
        let cur = STATE.load(Ordering::Relaxed);
        let mut x = cur.wrapping_add(0x9E37_79B9_7F4A_7C15);
        if STATE
            .compare_exchange_weak(cur, x, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            return x ^ (x >> 31);
        }
    }
}

fn byte_spec_parts(vm: &Vm, spec: Value) -> (u32, u32) {
    let size = vm
        .heap
        .car(spec)
        .unwrap_or(Value::NIL)
        .as_fixnum()
        .unwrap_or(0)
        .max(0) as u32;
    let pos = vm
        .heap
        .cdr(spec)
        .unwrap_or(Value::NIL)
        .as_fixnum()
        .unwrap_or(0)
        .max(0) as u32;
    (size, pos)
}

/// Canonical 978 exported symbols of the ANSI X3.226-1994 `COMMON-LISP` package.
pub const ANSI_CL_978_SYMBOLS: [&str; 978] = [
    "&ALLOW-OTHER-KEYS",
    "&AUX",
    "&BODY",
    "&ENVIRONMENT",
    "&KEY",
    "&OPTIONAL",
    "&REST",
    "&WHOLE",
    "*",
    "**",
    "***",
    "*BREAK-ON-SIGNALS*",
    "*COMPILE-FILE-PATHNAME*",
    "*COMPILE-FILE-TRUENAME*",
    "*COMPILE-PRINT*",
    "*COMPILE-VERBOSE*",
    "*DEBUG-IO*",
    "*DEBUGGER-HOOK*",
    "*DEFAULT-PATHNAME-DEFAULTS*",
    "*ERROR-OUTPUT*",
    "*FEATURES*",
    "*GENSYM-COUNTER*",
    "*LOAD-PATHNAME*",
    "*LOAD-PRINT*",
    "*LOAD-TRUENAME*",
    "*LOAD-VERBOSE*",
    "*MACROEXPAND-HOOK*",
    "*MODULES*",
    "*PACKAGE*",
    "*PRINT-ARRAY*",
    "*PRINT-BASE*",
    "*PRINT-CASE*",
    "*PRINT-CIRCLE*",
    "*PRINT-ESCAPE*",
    "*PRINT-GENSYM*",
    "*PRINT-LENGTH*",
    "*PRINT-LEVEL*",
    "*PRINT-LINES*",
    "*PRINT-MISER-WIDTH*",
    "*PRINT-PPRINT-DISPATCH*",
    "*PRINT-PRETTY*",
    "*PRINT-RADIX*",
    "*PRINT-READABLY*",
    "*PRINT-RIGHT-MARGIN*",
    "*QUERY-IO*",
    "*RANDOM-STATE*",
    "*READ-BASE*",
    "*READ-DEFAULT-FLOAT-FORMAT*",
    "*READ-EVAL*",
    "*READ-SUPPRESS*",
    "*READTABLE*",
    "*STANDARD-INPUT*",
    "*STANDARD-OUTPUT*",
    "*TERMINAL-IO*",
    "*TRACE-OUTPUT*",
    "+",
    "++",
    "+++",
    "-",
    "/",
    "//",
    "///",
    "/=",
    "1+",
    "1-",
    "<",
    "<=",
    "=",
    ">",
    ">=",
    "ABORT",
    "ABS",
    "ACONS",
    "ACOS",
    "ACOSH",
    "ADD-METHOD",
    "ADJOIN",
    "ADJUST-ARRAY",
    "ADJUSTABLE-ARRAY-P",
    "ALLOCATE-INSTANCE",
    "ALPHA-CHAR-P",
    "ALPHANUMERICP",
    "AND",
    "APPEND",
    "APPLY",
    "APROPOS",
    "APROPOS-LIST",
    "AREF",
    "ARITHMETIC-ERROR",
    "ARITHMETIC-ERROR-OPERANDS",
    "ARITHMETIC-ERROR-OPERATION",
    "ARRAY",
    "ARRAY-DIMENSION",
    "ARRAY-DIMENSION-LIMIT",
    "ARRAY-DIMENSIONS",
    "ARRAY-DISPLACEMENT",
    "ARRAY-ELEMENT-TYPE",
    "ARRAY-HAS-FILL-POINTER-P",
    "ARRAY-IN-BOUNDS-P",
    "ARRAY-RANK",
    "ARRAY-RANK-LIMIT",
    "ARRAY-ROW-MAJOR-INDEX",
    "ARRAY-TOTAL-SIZE",
    "ARRAY-TOTAL-SIZE-LIMIT",
    "ARRAYP",
    "ASH",
    "ASIN",
    "ASINH",
    "ASSERT",
    "ASSOC",
    "ASSOC-IF",
    "ASSOC-IF-NOT",
    "ATAN",
    "ATANH",
    "ATOM",
    "BASE-CHAR",
    "BASE-STRING",
    "BIGNUM",
    "BIT",
    "BIT-AND",
    "BIT-ANDC1",
    "BIT-ANDC2",
    "BIT-EQV",
    "BIT-IOR",
    "BIT-NAND",
    "BIT-NOR",
    "BIT-NOT",
    "BIT-ORC1",
    "BIT-ORC2",
    "BIT-VECTOR",
    "BIT-VECTOR-P",
    "BIT-XOR",
    "BLOCK",
    "BOOLE",
    "BOOLE-1",
    "BOOLE-2",
    "BOOLE-AND",
    "BOOLE-ANDC1",
    "BOOLE-ANDC2",
    "BOOLE-C1",
    "BOOLE-C2",
    "BOOLE-CLR",
    "BOOLE-EQV",
    "BOOLE-IOR",
    "BOOLE-NAND",
    "BOOLE-NOR",
    "BOOLE-ORC1",
    "BOOLE-ORC2",
    "BOOLE-SET",
    "BOOLE-XOR",
    "BOOLEAN",
    "BOTH-CASE-P",
    "BOUNDP",
    "BREAK",
    "BROADCAST-STREAM",
    "BROADCAST-STREAM-STREAMS",
    "BUILT-IN-CLASS",
    "BUTLAST",
    "BYTE",
    "BYTE-POSITION",
    "BYTE-SIZE",
    "CAAAAR",
    "CAAADR",
    "CAAAR",
    "CAADAR",
    "CAADDR",
    "CAADR",
    "CAAR",
    "CADAAR",
    "CADADR",
    "CADAR",
    "CADDAR",
    "CADDDR",
    "CADDR",
    "CADR",
    "CALL-ARGUMENTS-LIMIT",
    "CALL-METHOD",
    "CALL-NEXT-METHOD",
    "CAR",
    "CASE",
    "CATCH",
    "CCASE",
    "CDAAAR",
    "CDAADR",
    "CDAAR",
    "CDADAR",
    "CDADDR",
    "CDADR",
    "CDAR",
    "CDDAAR",
    "CDDADR",
    "CDDAR",
    "CDDDAR",
    "CDDDDR",
    "CDDDR",
    "CDDR",
    "CDR",
    "CEILING",
    "CELL-ERROR",
    "CELL-ERROR-NAME",
    "CERROR",
    "CHANGE-CLASS",
    "CHAR",
    "CHAR-CODE",
    "CHAR-CODE-LIMIT",
    "CHAR-DOWNCASE",
    "CHAR-EQUAL",
    "CHAR-GREATERP",
    "CHAR-INT",
    "CHAR-LESSP",
    "CHAR-NAME",
    "CHAR-NOT-EQUAL",
    "CHAR-NOT-GREATERP",
    "CHAR-NOT-LESSP",
    "CHAR-UPCASE",
    "CHAR/=",
    "CHAR<",
    "CHAR<=",
    "CHAR=",
    "CHAR>",
    "CHAR>=",
    "CHARACTER",
    "CHARACTERP",
    "CHECK-TYPE",
    "CIS",
    "CLASS",
    "CLASS-NAME",
    "CLASS-OF",
    "CLEAR-INPUT",
    "CLEAR-OUTPUT",
    "CLOSE",
    "CLRHASH",
    "CODE-CHAR",
    "COERCE",
    "COMPILATION-SPEED",
    "COMPILE",
    "COMPILE-FILE",
    "COMPILE-FILE-PATHNAME",
    "COMPILED-FUNCTION",
    "COMPILED-FUNCTION-P",
    "COMPILER-MACRO",
    "COMPILER-MACRO-FUNCTION",
    "COMPLEMENT",
    "COMPLEX",
    "COMPLEXP",
    "COMPUTE-APPLICABLE-METHODS",
    "COMPUTE-RESTARTS",
    "CONCATENATE",
    "CONCATENATED-STREAM",
    "CONCATENATED-STREAM-STREAMS",
    "COND",
    "CONDITION",
    "CONJUGATE",
    "CONS",
    "CONSP",
    "CONSTANTLY",
    "CONSTANTP",
    "CONTINUE",
    "CONTROL-ERROR",
    "COPY-ALIST",
    "COPY-LIST",
    "COPY-PPRINT-DISPATCH",
    "COPY-READTABLE",
    "COPY-SEQ",
    "COPY-STRUCTURE",
    "COPY-SYMBOL",
    "COPY-TREE",
    "COS",
    "COSH",
    "COUNT",
    "COUNT-IF",
    "COUNT-IF-NOT",
    "CTYPECASE",
    "DEBUG",
    "DECF",
    "DECLAIM",
    "DECLARATION",
    "DECLARE",
    "DECODE-FLOAT",
    "DECODE-UNIVERSAL-TIME",
    "DEFCLASS",
    "DEFCONSTANT",
    "DEFGENERIC",
    "DEFINE-COMPILER-MACRO",
    "DEFINE-CONDITION",
    "DEFINE-METHOD-COMBINATION",
    "DEFINE-MODIFY-MACRO",
    "DEFINE-SETF-EXPANDER",
    "DEFINE-SYMBOL-MACRO",
    "DEFMACRO",
    "DEFMETHOD",
    "DEFPACKAGE",
    "DEFPARAMETER",
    "DEFSETF",
    "DEFSTRUCT",
    "DEFTYPE",
    "DEFUN",
    "DEFVAR",
    "DELETE",
    "DELETE-DUPLICATES",
    "DELETE-FILE",
    "DELETE-IF",
    "DELETE-IF-NOT",
    "DELETE-PACKAGE",
    "DENOMINATOR",
    "DEPOSIT-FIELD",
    "DESCRIBE",
    "DESCRIBE-OBJECT",
    "DESTRUCTURING-BIND",
    "DIGIT-CHAR",
    "DIGIT-CHAR-P",
    "DIRECTORY",
    "DIRECTORY-NAMESTRING",
    "DISASSEMBLE",
    "DIVISION-BY-ZERO",
    "DO",
    "DO*",
    "DO-ALL-SYMBOLS",
    "DO-EXTERNAL-SYMBOLS",
    "DO-SYMBOLS",
    "DOCUMENTATION",
    "DOLIST",
    "DOTIMES",
    "DOUBLE-FLOAT",
    "DOUBLE-FLOAT-EPSILON",
    "DOUBLE-FLOAT-NEGATIVE-EPSILON",
    "DPB",
    "DRIBBLE",
    "DYNAMIC-EXTENT",
    "ECASE",
    "ECHO-STREAM",
    "ECHO-STREAM-INPUT-STREAM",
    "ECHO-STREAM-OUTPUT-STREAM",
    "ED",
    "EIGHTH",
    "ELT",
    "ENCODE-UNIVERSAL-TIME",
    "END-OF-FILE",
    "ENDP",
    "ENOUGH-NAMESTRING",
    "ENSURE-DIRECTORIES-EXIST",
    "ENSURE-GENERIC-FUNCTION",
    "EQ",
    "EQL",
    "EQUAL",
    "EQUALP",
    "ERROR",
    "ETYPECASE",
    "EVAL",
    "EVAL-WHEN",
    "EVENP",
    "EVERY",
    "EXP",
    "EXPORT",
    "EXPT",
    "EXTENDED-CHAR",
    "FBOUNDP",
    "FCEILING",
    "FDEFINITION",
    "FFLOOR",
    "FIFTH",
    "FILE-AUTHOR",
    "FILE-ERROR",
    "FILE-ERROR-PATHNAME",
    "FILE-LENGTH",
    "FILE-NAMESTRING",
    "FILE-POSITION",
    "FILE-STREAM",
    "FILE-STRING-LENGTH",
    "FILE-WRITE-DATE",
    "FILL",
    "FILL-POINTER",
    "FIND",
    "FIND-ALL-SYMBOLS",
    "FIND-CLASS",
    "FIND-IF",
    "FIND-IF-NOT",
    "FIND-METHOD",
    "FIND-PACKAGE",
    "FIND-RESTART",
    "FIND-SYMBOL",
    "FINISH-OUTPUT",
    "FIRST",
    "FIXNUM",
    "FLET",
    "FLOAT",
    "FLOAT-DIGITS",
    "FLOAT-PRECISION",
    "FLOAT-RADIX",
    "FLOAT-SIGN",
    "FLOATING-POINT-INEXACT",
    "FLOATING-POINT-INVALID-OPERATION",
    "FLOATING-POINT-OVERFLOW",
    "FLOATING-POINT-UNDERFLOW",
    "FLOATP",
    "FLOOR",
    "FMAKUNBOUND",
    "FORCE-OUTPUT",
    "FORMAT",
    "FORMATTER",
    "FOURTH",
    "FRESH-LINE",
    "FROUND",
    "FTRUNCATE",
    "FTYPE",
    "FUNCALL",
    "FUNCTION",
    "FUNCTION-KEYWORDS",
    "FUNCTION-LAMBDA-EXPRESSION",
    "FUNCTIONP",
    "GCD",
    "GENERIC-FUNCTION",
    "GENSYM",
    "GENTEMP",
    "GET",
    "GET-DECODED-TIME",
    "GET-DISPATCH-MACRO-CHARACTER",
    "GET-INTERNAL-REAL-TIME",
    "GET-INTERNAL-RUN-TIME",
    "GET-MACRO-CHARACTER",
    "GET-OUTPUT-STREAM-STRING",
    "GET-PROPERTIES",
    "GET-SETF-EXPANSION",
    "GET-UNIVERSAL-TIME",
    "GETF",
    "GETHASH",
    "GO",
    "GRAPHIC-CHAR-P",
    "HANDLER-BIND",
    "HANDLER-CASE",
    "HASH-TABLE",
    "HASH-TABLE-COUNT",
    "HASH-TABLE-P",
    "HASH-TABLE-REHASH-SIZE",
    "HASH-TABLE-REHASH-THRESHOLD",
    "HASH-TABLE-SIZE",
    "HASH-TABLE-TEST",
    "HOST-NAMESTRING",
    "IDENTITY",
    "IF",
    "IGNORABLE",
    "IGNORE",
    "IGNORE-ERRORS",
    "IMAGPART",
    "IMPORT",
    "IN-PACKAGE",
    "INCF",
    "INITIALIZE-INSTANCE",
    "INLINE",
    "INPUT-STREAM-P",
    "INSPECT",
    "INTEGER",
    "INTEGER-DECODE-FLOAT",
    "INTEGER-LENGTH",
    "INTEGERP",
    "INTERACTIVE-STREAM-P",
    "INTERN",
    "INTERNAL-TIME-UNITS-PER-SECOND",
    "INTERSECTION",
    "INVALID-METHOD-ERROR",
    "INVOKE-DEBUGGER",
    "INVOKE-RESTART",
    "INVOKE-RESTART-INTERACTIVELY",
    "ISQRT",
    "KEYWORD",
    "KEYWORDP",
    "LABELS",
    "LAMBDA",
    "LAMBDA-LIST-KEYWORDS",
    "LAMBDA-PARAMETERS-LIMIT",
    "LAST",
    "LCM",
    "LDB",
    "LDB-TEST",
    "LDIFF",
    "LEAST-NEGATIVE-DOUBLE-FLOAT",
    "LEAST-NEGATIVE-LONG-FLOAT",
    "LEAST-NEGATIVE-NORMALIZED-DOUBLE-FLOAT",
    "LEAST-NEGATIVE-NORMALIZED-LONG-FLOAT",
    "LEAST-NEGATIVE-NORMALIZED-SHORT-FLOAT",
    "LEAST-NEGATIVE-NORMALIZED-SINGLE-FLOAT",
    "LEAST-NEGATIVE-SHORT-FLOAT",
    "LEAST-NEGATIVE-SINGLE-FLOAT",
    "LEAST-POSITIVE-DOUBLE-FLOAT",
    "LEAST-POSITIVE-LONG-FLOAT",
    "LEAST-POSITIVE-NORMALIZED-DOUBLE-FLOAT",
    "LEAST-POSITIVE-NORMALIZED-LONG-FLOAT",
    "LEAST-POSITIVE-NORMALIZED-SHORT-FLOAT",
    "LEAST-POSITIVE-NORMALIZED-SINGLE-FLOAT",
    "LEAST-POSITIVE-SHORT-FLOAT",
    "LEAST-POSITIVE-SINGLE-FLOAT",
    "LENGTH",
    "LET",
    "LET*",
    "LISP-IMPLEMENTATION-TYPE",
    "LISP-IMPLEMENTATION-VERSION",
    "LIST",
    "LIST*",
    "LIST-ALL-PACKAGES",
    "LIST-LENGTH",
    "LISTEN",
    "LISTP",
    "LOAD",
    "LOAD-LOGICAL-PATHNAME-TRANSLATIONS",
    "LOAD-TIME-VALUE",
    "LOCALLY",
    "LOG",
    "LOGAND",
    "LOGANDC1",
    "LOGANDC2",
    "LOGBITP",
    "LOGCOUNT",
    "LOGEQV",
    "LOGICAL-PATHNAME",
    "LOGICAL-PATHNAME-TRANSLATIONS",
    "LOGIOR",
    "LOGNAND",
    "LOGNOR",
    "LOGNOT",
    "LOGORC1",
    "LOGORC2",
    "LOGTEST",
    "LOGXOR",
    "LONG-FLOAT",
    "LONG-FLOAT-EPSILON",
    "LONG-FLOAT-NEGATIVE-EPSILON",
    "LONG-SITE-NAME",
    "LOOP",
    "LOOP-FINISH",
    "LOWER-CASE-P",
    "MACHINE-INSTANCE",
    "MACHINE-TYPE",
    "MACHINE-VERSION",
    "MACRO-FUNCTION",
    "MACROEXPAND",
    "MACROEXPAND-1",
    "MACROLET",
    "MAKE-ARRAY",
    "MAKE-BROADCAST-STREAM",
    "MAKE-CONCATENATED-STREAM",
    "MAKE-CONDITION",
    "MAKE-DISPATCH-MACRO-CHARACTER",
    "MAKE-ECHO-STREAM",
    "MAKE-HASH-TABLE",
    "MAKE-INSTANCE",
    "MAKE-INSTANCES-OBSOLETE",
    "MAKE-LIST",
    "MAKE-LOAD-FORM",
    "MAKE-LOAD-FORM-SAVING-SLOTS",
    "MAKE-METHOD",
    "MAKE-PACKAGE",
    "MAKE-PATHNAME",
    "MAKE-RANDOM-STATE",
    "MAKE-SEQUENCE",
    "MAKE-STRING",
    "MAKE-STRING-INPUT-STREAM",
    "MAKE-STRING-OUTPUT-STREAM",
    "MAKE-SYMBOL",
    "MAKE-SYNONYM-STREAM",
    "MAKE-TWO-WAY-STREAM",
    "MAKUNBOUND",
    "MAP",
    "MAP-INTO",
    "MAPC",
    "MAPCAN",
    "MAPCAR",
    "MAPCON",
    "MAPHASH",
    "MAPL",
    "MAPLIST",
    "MASK-FIELD",
    "MAX",
    "MEMBER",
    "MEMBER-IF",
    "MEMBER-IF-NOT",
    "MERGE",
    "MERGE-PATHNAMES",
    "METHOD",
    "METHOD-COMBINATION",
    "METHOD-COMBINATION-ERROR",
    "METHOD-QUALIFIERS",
    "MIN",
    "MINUSP",
    "MISMATCH",
    "MOD",
    "MOST-NEGATIVE-DOUBLE-FLOAT",
    "MOST-NEGATIVE-FIXNUM",
    "MOST-NEGATIVE-LONG-FLOAT",
    "MOST-NEGATIVE-SHORT-FLOAT",
    "MOST-NEGATIVE-SINGLE-FLOAT",
    "MOST-POSITIVE-DOUBLE-FLOAT",
    "MOST-POSITIVE-FIXNUM",
    "MOST-POSITIVE-LONG-FLOAT",
    "MOST-POSITIVE-SHORT-FLOAT",
    "MOST-POSITIVE-SINGLE-FLOAT",
    "MUFFLE-WARNING",
    "MULTIPLE-VALUE-BIND",
    "MULTIPLE-VALUE-CALL",
    "MULTIPLE-VALUE-LIST",
    "MULTIPLE-VALUE-PROG1",
    "MULTIPLE-VALUE-SETQ",
    "MULTIPLE-VALUES-LIMIT",
    "NAME-CHAR",
    "NAMESTRING",
    "NBUTLAST",
    "NCONC",
    "NEXT-METHOD-P",
    "NIL",
    "NINTERSECTION",
    "NINTH",
    "NO-APPLICABLE-METHOD",
    "NO-NEXT-METHOD",
    "NOT",
    "NOTANY",
    "NOTEVERY",
    "NOTINLINE",
    "NRECONC",
    "NREVERSE",
    "NSET-DIFFERENCE",
    "NSET-EXCLUSIVE-OR",
    "NSTRING-CAPITALIZE",
    "NSTRING-DOWNCASE",
    "NSTRING-UPCASE",
    "NSUBLIS",
    "NSUBST",
    "NSUBST-IF",
    "NSUBST-IF-NOT",
    "NSUBSTITUTE",
    "NSUBSTITUTE-IF",
    "NSUBSTITUTE-IF-NOT",
    "NTH",
    "NTH-VALUE",
    "NTHCDR",
    "NULL",
    "NUMBER",
    "NUMBERP",
    "NUMERATOR",
    "NUNION",
    "ODDP",
    "OPEN",
    "OPEN-STREAM-P",
    "OPTIMIZE",
    "OR",
    "OTHERWISE",
    "OUTPUT-STREAM-P",
    "PACKAGE",
    "PACKAGE-ERROR",
    "PACKAGE-ERROR-PACKAGE",
    "PACKAGE-NAME",
    "PACKAGE-NICKNAMES",
    "PACKAGE-SHADOWING-SYMBOLS",
    "PACKAGE-USE-LIST",
    "PACKAGE-USED-BY-LIST",
    "PACKAGEP",
    "PAIRLIS",
    "PARSE-ERROR",
    "PARSE-INTEGER",
    "PARSE-NAMESTRING",
    "PATHNAME",
    "PATHNAME-DEVICE",
    "PATHNAME-DIRECTORY",
    "PATHNAME-HOST",
    "PATHNAME-MATCH-P",
    "PATHNAME-NAME",
    "PATHNAME-TYPE",
    "PATHNAME-VERSION",
    "PATHNAMEP",
    "PEEK-CHAR",
    "PHASE",
    "PI",
    "PLUSP",
    "POP",
    "POSITION",
    "POSITION-IF",
    "POSITION-IF-NOT",
    "PPRINT",
    "PPRINT-DISPATCH",
    "PPRINT-EXIT-IF-LIST-EXHAUSTED",
    "PPRINT-FILL",
    "PPRINT-INDENT",
    "PPRINT-LINEAR",
    "PPRINT-LOGICAL-BLOCK",
    "PPRINT-NEWLINE",
    "PPRINT-POP",
    "PPRINT-TAB",
    "PPRINT-TABULAR",
    "PRIN1",
    "PRIN1-TO-STRING",
    "PRINC",
    "PRINC-TO-STRING",
    "PRINT",
    "PRINT-NOT-READABLE",
    "PRINT-NOT-READABLE-OBJECT",
    "PRINT-OBJECT",
    "PRINT-UNREADABLE-OBJECT",
    "PROBE-FILE",
    "PROCLAIM",
    "PROG",
    "PROG*",
    "PROG1",
    "PROG2",
    "PROGN",
    "PROGRAM-ERROR",
    "PROGV",
    "PROVIDE",
    "PSETF",
    "PSETQ",
    "PUSH",
    "PUSHNEW",
    "QUOTE",
    "RANDOM",
    "RANDOM-STATE",
    "RANDOM-STATE-P",
    "RASSOC",
    "RASSOC-IF",
    "RASSOC-IF-NOT",
    "RATIO",
    "RATIONAL",
    "RATIONALIZE",
    "RATIONALP",
    "READ",
    "READ-BYTE",
    "READ-CHAR",
    "READ-CHAR-NO-HANG",
    "READ-DELIMITED-LIST",
    "READ-FROM-STRING",
    "READ-LINE",
    "READ-PRESERVING-WHITESPACE",
    "READ-SEQUENCE",
    "READER-ERROR",
    "READTABLE",
    "READTABLE-CASE",
    "READTABLEP",
    "REAL",
    "REALP",
    "REALPART",
    "REDUCE",
    "REINITIALIZE-INSTANCE",
    "REM",
    "REMF",
    "REMHASH",
    "REMOVE",
    "REMOVE-DUPLICATES",
    "REMOVE-IF",
    "REMOVE-IF-NOT",
    "REMOVE-METHOD",
    "REMPROP",
    "RENAME-FILE",
    "RENAME-PACKAGE",
    "REPLACE",
    "REQUIRE",
    "REST",
    "RESTART",
    "RESTART-BIND",
    "RESTART-CASE",
    "RESTART-NAME",
    "RETURN",
    "RETURN-FROM",
    "REVAPPEND",
    "REVERSE",
    "ROOM",
    "ROTATEF",
    "ROUND",
    "ROW-MAJOR-AREF",
    "RPLACA",
    "RPLACD",
    "SAFETY",
    "SATISFIES",
    "SBIT",
    "SCALE-FLOAT",
    "SCHAR",
    "SEARCH",
    "SECOND",
    "SEQUENCE",
    "SERIOUS-CONDITION",
    "SET",
    "SET-DIFFERENCE",
    "SET-DISPATCH-MACRO-CHARACTER",
    "SET-EXCLUSIVE-OR",
    "SET-MACRO-CHARACTER",
    "SET-PPRINT-DISPATCH",
    "SET-SYNTAX-FROM-CHAR",
    "SETF",
    "SETQ",
    "SEVENTH",
    "SHADOW",
    "SHADOWING-IMPORT",
    "SHARED-INITIALIZE",
    "SHIFTF",
    "SHORT-FLOAT",
    "SHORT-FLOAT-EPSILON",
    "SHORT-FLOAT-NEGATIVE-EPSILON",
    "SHORT-SITE-NAME",
    "SIGNAL",
    "SIGNED-BYTE",
    "SIGNUM",
    "SIMPLE-ARRAY",
    "SIMPLE-BASE-STRING",
    "SIMPLE-BIT-VECTOR",
    "SIMPLE-BIT-VECTOR-P",
    "SIMPLE-CONDITION",
    "SIMPLE-CONDITION-FORMAT-ARGUMENTS",
    "SIMPLE-CONDITION-FORMAT-CONTROL",
    "SIMPLE-ERROR",
    "SIMPLE-STRING",
    "SIMPLE-STRING-P",
    "SIMPLE-TYPE-ERROR",
    "SIMPLE-VECTOR",
    "SIMPLE-VECTOR-P",
    "SIMPLE-WARNING",
    "SIN",
    "SINGLE-FLOAT",
    "SINGLE-FLOAT-EPSILON",
    "SINGLE-FLOAT-NEGATIVE-EPSILON",
    "SINH",
    "SIXTH",
    "SLEEP",
    "SLOT-BOUNDP",
    "SLOT-EXISTS-P",
    "SLOT-MAKUNBOUND",
    "SLOT-MISSING",
    "SLOT-UNBOUND",
    "SLOT-VALUE",
    "SOFTWARE-TYPE",
    "SOFTWARE-VERSION",
    "SOME",
    "SORT",
    "SPACE",
    "SPECIAL",
    "SPECIAL-OPERATOR-P",
    "SPEED",
    "SQRT",
    "STABLE-SORT",
    "STANDARD",
    "STANDARD-CHAR",
    "STANDARD-CHAR-P",
    "STANDARD-CLASS",
    "STANDARD-GENERIC-FUNCTION",
    "STANDARD-METHOD",
    "STANDARD-OBJECT",
    "STEP",
    "STORAGE-CONDITION",
    "STORE-VALUE",
    "STREAM",
    "STREAM-ELEMENT-TYPE",
    "STREAM-ERROR",
    "STREAM-ERROR-STREAM",
    "STREAM-EXTERNAL-FORMAT",
    "STREAMP",
    "STRING",
    "STRING-CAPITALIZE",
    "STRING-DOWNCASE",
    "STRING-EQUAL",
    "STRING-GREATERP",
    "STRING-LEFT-TRIM",
    "STRING-LESSP",
    "STRING-NOT-EQUAL",
    "STRING-NOT-GREATERP",
    "STRING-NOT-LESSP",
    "STRING-RIGHT-TRIM",
    "STRING-STREAM",
    "STRING-TRIM",
    "STRING-UPCASE",
    "STRING/=",
    "STRING<",
    "STRING<=",
    "STRING=",
    "STRING>",
    "STRING>=",
    "STRINGP",
    "STRUCTURE",
    "STRUCTURE-CLASS",
    "STRUCTURE-OBJECT",
    "STYLE-WARNING",
    "SUBLIS",
    "SUBSEQ",
    "SUBSETP",
    "SUBST",
    "SUBST-IF",
    "SUBST-IF-NOT",
    "SUBSTITUTE",
    "SUBSTITUTE-IF",
    "SUBSTITUTE-IF-NOT",
    "SUBTYPEP",
    "SVREF",
    "SXHASH",
    "SYMBOL",
    "SYMBOL-FUNCTION",
    "SYMBOL-MACROLET",
    "SYMBOL-NAME",
    "SYMBOL-PACKAGE",
    "SYMBOL-PLIST",
    "SYMBOL-VALUE",
    "SYMBOLP",
    "SYNONYM-STREAM",
    "SYNONYM-STREAM-SYMBOL",
    "T",
    "TAGBODY",
    "TAILP",
    "TAN",
    "TANH",
    "TENTH",
    "TERPRI",
    "THE",
    "THIRD",
    "THROW",
    "TIME",
    "TRACE",
    "TRANSLATE-LOGICAL-PATHNAME",
    "TRANSLATE-PATHNAME",
    "TREE-EQUAL",
    "TRUENAME",
    "TRUNCATE",
    "TWO-WAY-STREAM",
    "TWO-WAY-STREAM-INPUT-STREAM",
    "TWO-WAY-STREAM-OUTPUT-STREAM",
    "TYPE",
    "TYPE-ERROR",
    "TYPE-ERROR-DATUM",
    "TYPE-ERROR-EXPECTED-TYPE",
    "TYPE-OF",
    "TYPECASE",
    "TYPEP",
    "UNBOUND-SLOT",
    "UNBOUND-SLOT-INSTANCE",
    "UNBOUND-VARIABLE",
    "UNDEFINED-FUNCTION",
    "UNEXPORT",
    "UNINTERN",
    "UNION",
    "UNLESS",
    "UNREAD-CHAR",
    "UNSIGNED-BYTE",
    "UNTRACE",
    "UNUSE-PACKAGE",
    "UNWIND-PROTECT",
    "UPDATE-INSTANCE-FOR-DIFFERENT-CLASS",
    "UPDATE-INSTANCE-FOR-REDEFINED-CLASS",
    "UPGRADED-ARRAY-ELEMENT-TYPE",
    "UPGRADED-COMPLEX-PART-TYPE",
    "UPPER-CASE-P",
    "USE-PACKAGE",
    "USE-VALUE",
    "USER-HOMEDIR-PATHNAME",
    "VALUES",
    "VALUES-LIST",
    "VARIABLE",
    "VECTOR",
    "VECTOR-POP",
    "VECTOR-PUSH",
    "VECTOR-PUSH-EXTEND",
    "VECTORP",
    "WARN",
    "WARNING",
    "WHEN",
    "WILD-PATHNAME-P",
    "WITH-ACCESSORS",
    "WITH-COMPILATION-UNIT",
    "WITH-CONDITION-RESTARTS",
    "WITH-HASH-TABLE-ITERATOR",
    "WITH-INPUT-FROM-STRING",
    "WITH-OPEN-FILE",
    "WITH-OPEN-STREAM",
    "WITH-OUTPUT-TO-STRING",
    "WITH-PACKAGE-ITERATOR",
    "WITH-SIMPLE-RESTART",
    "WITH-SLOTS",
    "WITH-STANDARD-IO-SYNTAX",
    "WRITE",
    "WRITE-BYTE",
    "WRITE-CHAR",
    "WRITE-LINE",
    "WRITE-SEQUENCE",
    "WRITE-STRING",
    "WRITE-TO-STRING",
    "Y-OR-N-P",
    "YES-OR-NO-P",
    "ZEROP",
];

impl Vm {
    /// Intern, export, and bind all 978 ANSI X3.226-1994 `COMMON-LISP` symbols!
    pub fn register_all_978_ansi_symbols(&mut self) {
        let cl_pkg = self.heap.symbols.cl_pkg;
        for &sym_name in &ANSI_CL_978_SYMBOLS {
            let sym_id = self.heap.symbols.intern_in(cl_pkg, sym_name);
            self.heap.symbols.export(cl_pkg, sym_id);
        }

        // 1. Bind ANSI Constants (`BOOLE-*`, limits, `PI`, float epsilons)
        let int_consts: [(&str, i64); 25] = [
            ("BOOLE-CLR", 0),
            ("BOOLE-SET", 1),
            ("BOOLE-1", 2),
            ("BOOLE-2", 3),
            ("BOOLE-C1", 4),
            ("BOOLE-C2", 5),
            ("BOOLE-AND", 6),
            ("BOOLE-IOR", 7),
            ("BOOLE-XOR", 8),
            ("BOOLE-EQV", 9),
            ("BOOLE-NAND", 10),
            ("BOOLE-NOR", 11),
            ("BOOLE-ANDC1", 12),
            ("BOOLE-ANDC2", 13),
            ("BOOLE-ORC1", 14),
            ("BOOLE-ORC2", 15),
            ("ARRAY-DIMENSION-LIMIT", 1 << 30),
            ("ARRAY-RANK-LIMIT", 64),
            ("ARRAY-TOTAL-SIZE-LIMIT", 1 << 30),
            ("CALL-ARGUMENTS-LIMIT", 4096),
            ("CHAR-CODE-LIMIT", 0x0011_0000),
            ("LAMBDA-PARAMETERS-LIMIT", 4096),
            ("MULTIPLE-VALUES-LIMIT", 1024),
            ("INTERNAL-TIME-UNITS-PER-SECOND", 1_000_000),
            ("MOST-POSITIVE-FIXNUM", (1_i64 << 60) - 1),
        ];
        for (name, val) in int_consts {
            let s_val = self.heap.symbols.intern_cl(name);
            let sym = SymbolId(s_val.as_symbol_raw().unwrap());
            self.heap.symbols.set_val(sym, Value::from_fixnum(val));
            let entry = self.heap.symbols.get_mut(sym);
            entry.is_constant = true;
            entry.is_special = true;
        }
        let mnf = SymbolId(
            self.heap
                .symbols
                .intern_cl("MOST-NEGATIVE-FIXNUM")
                .as_symbol_raw()
                .unwrap(),
        );
        self.heap.symbols.set_val(mnf, Value::from_fixnum(-(1_i64 << 60)));
        self.heap.symbols.get_mut(mnf).is_constant = true;
        self.heap.symbols.get_mut(mnf).is_special = true;

        let pi_val = self.heap.alloc_f64(std::f64::consts::PI);
        let pi_sym = SymbolId(self.heap.symbols.intern_cl("PI").as_symbol_raw().unwrap());
        self.heap.symbols.set_val(pi_sym, pi_val);
        self.heap.symbols.get_mut(pi_sym).is_constant = true;
        self.heap.symbols.get_mut(pi_sym).is_special = true;

        let float_consts: [(&str, Value); 30] = [
            ("MOST-POSITIVE-SINGLE-FLOAT", Value::from_f32(f32::MAX)),
            ("MOST-NEGATIVE-SINGLE-FLOAT", Value::from_f32(-f32::MAX)),
            (
                "LEAST-POSITIVE-SINGLE-FLOAT",
                Value::from_f32(f32::from_bits(1)),
            ),
            (
                "LEAST-NEGATIVE-SINGLE-FLOAT",
                Value::from_f32(-f32::from_bits(1)),
            ),
            (
                "LEAST-POSITIVE-NORMALIZED-SINGLE-FLOAT",
                Value::from_f32(f32::MIN_POSITIVE),
            ),
            (
                "LEAST-NEGATIVE-NORMALIZED-SINGLE-FLOAT",
                Value::from_f32(-f32::MIN_POSITIVE),
            ),
            (
                "SINGLE-FLOAT-EPSILON",
                Value::from_f32((f32::EPSILON * 0.5).next_up()),
            ),
            (
                "SINGLE-FLOAT-NEGATIVE-EPSILON",
                Value::from_f32((f32::EPSILON * 0.25).next_up()),
            ),
            ("MOST-POSITIVE-SHORT-FLOAT", Value::from_f32(f32::MAX)),
            ("MOST-NEGATIVE-SHORT-FLOAT", Value::from_f32(-f32::MAX)),
            (
                "LEAST-POSITIVE-SHORT-FLOAT",
                Value::from_f32(f32::from_bits(1)),
            ),
            (
                "LEAST-NEGATIVE-SHORT-FLOAT",
                Value::from_f32(-f32::from_bits(1)),
            ),
            (
                "LEAST-POSITIVE-NORMALIZED-SHORT-FLOAT",
                Value::from_f32(f32::MIN_POSITIVE),
            ),
            (
                "LEAST-NEGATIVE-NORMALIZED-SHORT-FLOAT",
                Value::from_f32(-f32::MIN_POSITIVE),
            ),
            (
                "SHORT-FLOAT-EPSILON",
                Value::from_f32((f32::EPSILON * 0.5).next_up()),
            ),
            (
                "SHORT-FLOAT-NEGATIVE-EPSILON",
                Value::from_f32((f32::EPSILON * 0.25).next_up()),
            ),
            ("MOST-POSITIVE-DOUBLE-FLOAT", self.heap.alloc_f64(f64::MAX)),
            ("MOST-NEGATIVE-DOUBLE-FLOAT", self.heap.alloc_f64(-f64::MAX)),
            (
                "LEAST-POSITIVE-DOUBLE-FLOAT",
                self.heap.alloc_f64(f64::from_bits(1)),
            ),
            (
                "LEAST-NEGATIVE-DOUBLE-FLOAT",
                self.heap.alloc_f64(-f64::from_bits(1)),
            ),
            (
                "LEAST-POSITIVE-NORMALIZED-DOUBLE-FLOAT",
                self.heap.alloc_f64(f64::MIN_POSITIVE),
            ),
            (
                "LEAST-NEGATIVE-NORMALIZED-DOUBLE-FLOAT",
                self.heap.alloc_f64(-f64::MIN_POSITIVE),
            ),
            (
                "DOUBLE-FLOAT-EPSILON",
                self.heap.alloc_f64((f64::EPSILON * 0.5).next_up()),
            ),
            (
                "DOUBLE-FLOAT-NEGATIVE-EPSILON",
                self.heap.alloc_f64((f64::EPSILON * 0.25).next_up()),
            ),
            ("MOST-POSITIVE-LONG-FLOAT", self.heap.alloc_f64(f64::MAX)),
            ("MOST-NEGATIVE-LONG-FLOAT", self.heap.alloc_f64(-f64::MAX)),
            (
                "LEAST-POSITIVE-LONG-FLOAT",
                self.heap.alloc_f64(f64::from_bits(1)),
            ),
            (
                "LEAST-NEGATIVE-LONG-FLOAT",
                self.heap.alloc_f64(-f64::from_bits(1)),
            ),
            (
                "LONG-FLOAT-EPSILON",
                self.heap.alloc_f64((f64::EPSILON * 0.5).next_up()),
            ),
            (
                "LONG-FLOAT-NEGATIVE-EPSILON",
                self.heap.alloc_f64((f64::EPSILON * 0.25).next_up()),
            ),
        ];
        for (name, val) in float_consts {
            let sym = SymbolId(self.heap.symbols.intern_cl(name).as_symbol_raw().unwrap());
            self.heap.symbols.set_val(sym, val);
            let entry = self.heap.symbols.get_mut(sym);
            entry.is_constant = true;
            entry.is_special = true;
        }
        for (name, val) in [
            (
                "LEAST-POSITIVE-NORMALIZED-LONG-FLOAT",
                self.heap.alloc_f64(f64::MIN_POSITIVE),
            ),
            (
                "LEAST-NEGATIVE-NORMALIZED-LONG-FLOAT",
                self.heap.alloc_f64(-f64::MIN_POSITIVE),
            ),
        ] {
            let sym = SymbolId(self.heap.symbols.intern_cl(name).as_symbol_raw().unwrap());
            self.heap.symbols.set_val(sym, val);
            let entry = self.heap.symbols.get_mut(sym);
            entry.is_constant = true;
            entry.is_special = true;
        }

        let llk_items: Vec<Value> = [
            "&OPTIONAL",
            "&REST",
            "&BODY",
            "&KEY",
            "&ALLOW-OTHER-KEYS",
            "&AUX",
            "&WHOLE",
            "&ENVIRONMENT",
        ]
        .iter()
        .map(|kw| self.heap.symbols.intern_cl(kw))
        .collect();
        let llk_list = self.heap.list(&llk_items);
        let llk_sym = SymbolId(
            self.heap
                .symbols
                .intern_cl("LAMBDA-LIST-KEYWORDS")
                .as_symbol_raw()
                .unwrap(),
        );
        self.heap.symbols.set_val(llk_sym, llk_list);
        self.heap.symbols.get_mut(llk_sym).is_constant = true;
        self.heap.symbols.get_mut(llk_sym).is_special = true;

        // Special Variables (`*READ-BASE*`, `*PRINT-BASE*`, `*GENSYM-COUNTER*`, etc.)
        for (name, init_val) in [
            ("*READ-BASE*", Value::from_fixnum(10)),
            ("*PRINT-BASE*", Value::from_fixnum(10)),
            ("*GENSYM-COUNTER*", Value::from_fixnum(1)),
            ("*PRINT-ESCAPE*", Value::T),
            ("*PRINT-READABLY*", Value::NIL),
            ("*PRINT-RADIX*", Value::NIL),
            ("*PRINT-CIRCLE*", Value::NIL),
            ("*PRINT-PRETTY*", Value::NIL),
            ("*PRINT-GENSYM*", Value::T),
            ("*PRINT-ARRAY*", Value::T),
            ("*PRINT-CASE*", self.heap.symbols.intern(":UPCASE")),
            ("*PRINT-LEVEL*", Value::NIL),
            ("*PRINT-LENGTH*", Value::NIL),
            ("*PRINT-LINES*", Value::NIL),
            ("*PRINT-MISER-WIDTH*", Value::NIL),
            ("*PRINT-RIGHT-MARGIN*", Value::NIL),
            ("*READ-EVAL*", Value::T),
            ("*READ-SUPPRESS*", Value::NIL),
            ("*STANDARD-INPUT*", Value::T),
            ("*STANDARD-OUTPUT*", Value::T),
            ("*ERROR-OUTPUT*", Value::T),
            ("*TRACE-OUTPUT*", Value::T),
            ("*QUERY-IO*", Value::T),
            ("*DEBUG-IO*", Value::T),
            ("*TERMINAL-IO*", Value::T),
            ("*MODULES*", Value::NIL),
            ("*", Value::NIL),
            ("**", Value::NIL),
            ("***", Value::NIL),
            ("+", Value::NIL),
            ("++", Value::NIL),
            ("+++", Value::NIL),
            ("-", Value::NIL),
            ("/", Value::NIL),
            ("//", Value::NIL),
            ("///", Value::NIL),
            (
                "*READ-DEFAULT-FLOAT-FORMAT*",
                self.heap.symbols.intern_cl("SINGLE-FLOAT"),
            ),
        ] {
            let s_val = self.heap.symbols.intern_cl(name);
            let sym = SymbolId(s_val.as_symbol_raw().unwrap());
            self.heap.symbols.set_val(sym, init_val);
            let entry = self.heap.symbols.get_mut(sym);
            entry.is_special = true;
        }

        // 2. Byte Specifier & Bit-Manipulation Primitives (`BYTE`, `BYTE-SIZE`, `BYTE-POSITION`, `LDB`, `LDB-TEST`, `DPB`, `BOOLE`, `LOGBITP`, `LOGCOUNT`, `INTEGER-LENGTH`, `ISQRT`)
        self.def_builtin("BYTE", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "BYTE requires 2 arguments", Value::NIL));
            }
            Ok(vm.heap.cons(args[0], args[1]))
        });
        self.def_builtin("BYTE-SIZE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "BYTE-SIZE requires 1 argument", Value::NIL));
            }
            vm.heap
                .car(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("BYTE-POSITION", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "BYTE-POSITION requires 1 argument", Value::NIL));
            }
            vm.heap
                .cdr(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("LDB", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "LDB requires 2 arguments", Value::NIL));
            }
            let (size, pos) = byte_spec_parts(vm, args[0]);
            let n = vm.heap.get_bigint(args[1]).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "LDB expects INTEGER", args[1])
            })?;
            let mask = BigInt::one().shl_bits(size).sub(&BigInt::one());
            Ok(vm.heap.alloc_bigint(n.shr_bits(pos).bitand(&mask)))
        });
        self.def_builtin("LDB-TEST", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "LDB-TEST requires 2 arguments", Value::NIL));
            }
            let (size, pos) = byte_spec_parts(vm, args[0]);
            let n = vm.heap.get_bigint(args[1]).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "LDB-TEST expects INTEGER", args[1])
            })?;
            let mask = BigInt::one().shl_bits(size).sub(&BigInt::one());
            Ok(if !n.shr_bits(pos).bitand(&mask).is_zero() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("DPB", |vm, args| {
            if args.len() != 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "DPB requires 3 arguments", Value::NIL));
            }
            let newbyte = vm.heap.get_bigint(args[0]).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "DPB expects INTEGER", args[0])
            })?;
            let (size, pos) = byte_spec_parts(vm, args[1]);
            let integer = vm.heap.get_bigint(args[2]).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "DPB expects INTEGER", args[2])
            })?;
            let mask = BigInt::one().shl_bits(size).sub(&BigInt::one());
            let shifted_mask = mask.shl_bits(pos);
            let cleared = integer.bitand(&shifted_mask.bitnot());
            let inserted = cleared.bitor(&newbyte.bitand(&mask).shl_bits(pos));
            Ok(vm.heap.alloc_bigint(inserted))
        });
        self.def_builtin("BOOLE", |vm, args| {
            if args.len() != 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "BOOLE requires 3 arguments", Value::NIL));
            }
            let op = args[0].as_fixnum().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "BOOLE expects op code", args[0])
            })?;
            let a = vm.heap.get_bigint(args[1]).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "BOOLE expects INTEGER", args[1])
            })?;
            let b = vm.heap.get_bigint(args[2]).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "BOOLE expects INTEGER", args[2])
            })?;
            let res = match op {
                1 => BigInt::from_i64(-1),
                2 => a,
                3 => b,
                4 => a.bitnot(),
                5 => b.bitnot(),
                6 => a.bitand(&b),
                7 => a.bitor(&b),
                8 => a.bitxor(&b),
                9 => a.bitxor(&b).bitnot(),
                10 => a.bitand(&b).bitnot(),
                11 => a.bitor(&b).bitnot(),
                12 => a.bitnot().bitand(&b),
                13 => a.bitand(&b.bitnot()),
                14 => a.bitnot().bitor(&b),
                15 => a.bitor(&b.bitnot()),
                _ => BigInt::ZERO,
            };
            Ok(vm.heap.alloc_bigint(res))
        });
        self.def_builtin("LOGBITP", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOGBITP requires 2 arguments", Value::NIL));
            }
            vm.logbitp_fast(args[0], args[1])
        });
        self.def_builtin("LOGCOUNT", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOGCOUNT requires 1 argument", Value::NIL));
            }
            let n = vm.heap.get_bigint(args[0]).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "LOGCOUNT expects INTEGER", args[0])
            })?;
            Ok(Value::from_fixnum(i64::from(n.logcount())))
        });
        self.def_builtin("INTEGER-LENGTH", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "INTEGER-LENGTH requires 1 argument", Value::NIL));
            }
            let n = vm.heap.get_bigint(args[0]).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "INTEGER-LENGTH expects INTEGER", args[0])
            })?;
            Ok(Value::from_fixnum(i64::from(n.bit_length())))
        });
        self.def_builtin("ISQRT", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ISQRT requires 1 argument", Value::NIL));
            }
            let n = vm.heap.get_bigint(args[0]).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "ISQRT requires non-negative integer", args[0])
            })?;
            let root = n.isqrt().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "ISQRT requires non-negative integer", args[0])
            })?;
            Ok(vm.heap.alloc_bigint(root))
        });

        // 3. Character & String Suite (`ALPHA-CHAR-P`, `DIGIT-CHAR-P`, `CHAR-UPCASE`, `CHAR-DOWNCASE`, `CHAR-CODE`, `CODE-CHAR`, `CHAR=`, `CHAR-EQUAL`, `STRING-TRIM`, `STRING-CAPITALIZE`, `MAKE-STRING`)
        self.def_builtin("CHARACTERP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CHARACTERP requires 1 argument", Value::NIL));
            }
            Ok(if args[0].as_char().is_some() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("ALPHA-CHAR-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ALPHA-CHAR-P requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "ALPHA-CHAR-P expects a CHARACTER", args[0])
            })?;
            Ok(if c.is_alphabetic() { Value::T } else { Value::NIL })
        });
        self.def_builtin("ALPHANUMERICP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ALPHANUMERICP requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "ALPHANUMERICP expects a CHARACTER", args[0])
            })?;
            Ok(if c.is_alphanumeric() { Value::T } else { Value::NIL })
        });
        self.def_builtin("DIGIT-CHAR-P", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "DIGIT-CHAR-P requires 1 or 2 arguments", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "DIGIT-CHAR-P expects a CHARACTER", args[0])
            })?;
            let radix = if let Some(&rv) = args.get(1) {
                rv.as_fixnum()
                    .filter(|&r| (2..=36).contains(&r))
                    .ok_or_else(|| vm.make_error("TYPE-ERROR", "Radix must be an integer 2..36", rv))?
                    as u32
            } else {
                10
            };
            if let Some(d) = c.to_digit(radix) {
                Ok(Value::from_fixnum(d as i64))
            } else {
                Ok(Value::NIL)
            }
        });
        self.def_builtin("CHAR-UPCASE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CHAR-UPCASE requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "CHAR-UPCASE expects a CHARACTER", args[0])
            })?;
            let mut it = c.to_uppercase();
            let up = match (it.next(), it.next()) {
                (Some(u), None) => u,
                _ => c,
            };
            Ok(Value::from_char(up))
        });
        self.def_builtin("CHAR-DOWNCASE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CHAR-DOWNCASE requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "CHAR-DOWNCASE expects a CHARACTER", args[0])
            })?;
            let mut it = c.to_lowercase();
            let down = match (it.next(), it.next()) {
                (Some(d), None) => d,
                _ => c,
            };
            Ok(Value::from_char(down))
        });
        self.def_builtin("UPPER-CASE-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "UPPER-CASE-P requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "UPPER-CASE-P expects a CHARACTER", args[0])
            })?;
            Ok(if c.is_uppercase() { Value::T } else { Value::NIL })
        });
        self.def_builtin("LOWER-CASE-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOWER-CASE-P requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "LOWER-CASE-P expects a CHARACTER", args[0])
            })?;
            Ok(if c.is_lowercase() { Value::T } else { Value::NIL })
        });
        self.def_builtin("BOTH-CASE-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "BOTH-CASE-P requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "BOTH-CASE-P expects a CHARACTER", args[0])
            })?;
            Ok(if c.is_uppercase() || c.is_lowercase() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("STANDARD-CHAR-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "STANDARD-CHAR-P requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "STANDARD-CHAR-P expects a CHARACTER", args[0])
            })?;
            Ok(if c == '\n' || (' '..='~').contains(&c) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("GRAPHIC-CHAR-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "GRAPHIC-CHAR-P requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "GRAPHIC-CHAR-P expects a CHARACTER", args[0])
            })?;
            Ok(if c >= ' ' && !c.is_control() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("DIGIT-CHAR", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "DIGIT-CHAR requires 1 or 2 arguments", Value::NIL));
            }
            let weight = args[0].as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "DIGIT-CHAR weight must be a non-negative integer", args[0])
            })?;
            let radix = if let Some(&rv) = args.get(1) {
                rv.as_fixnum()
                    .filter(|&r| (2..=36).contains(&r))
                    .ok_or_else(|| vm.make_error("TYPE-ERROR", "Radix must be an integer 2..36", rv))?
            } else {
                10
            };
            if weight >= radix {
                return Ok(Value::NIL);
            }
            Ok(char::from_digit(weight as u32, radix as u32)
                .map_or(Value::NIL, |c| Value::from_char(c.to_ascii_uppercase())))
        });
        self.def_builtin("CHARACTER", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CHARACTER requires 1 argument", Value::NIL));
            }
            if args[0].as_char().is_some() {
                return Ok(args[0]);
            }
            let s = vm.string_designator_exact(args[0])?;
            let mut chars = s.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                Ok(Value::from_char(c))
            } else {
                Err(vm.make_error("TYPE-ERROR", "Cannot coerce to CHARACTER", args[0]))
            }
        });
        self.def_builtin("CHAR-NAME", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CHAR-NAME requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "CHAR-NAME expects a CHARACTER", args[0])
            })?;
            let name = match c {
                ' ' => Some("Space".to_string()),
                '\n' => Some("Newline".to_string()),
                '\t' => Some("Tab".to_string()),
                '\r' => Some("Return".to_string()),
                '\x08' => Some("Backspace".to_string()),
                '\x0C' => Some("Page".to_string()),
                '\x7F' => Some("Rubout".to_string()),
                '\0' => Some("Nul".to_string()),
                c if c.is_control() => Some(format!("U+{:04X}", c as u32)),
                _ => None,
            };
            Ok(name.map_or(Value::NIL, |n| vm.heap.alloc_str(&n)))
        });
        self.def_builtin("NAME-CHAR", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "NAME-CHAR requires 1 argument", Value::NIL));
            }
            let s = vm.string_designator_exact(args[0])?;
            let ch = match s.to_ascii_uppercase().as_str() {
                "SPACE" => Some(' '),
                "NEWLINE" | "LINEFEED" => Some('\n'),
                "TAB" => Some('\t'),
                "RETURN" => Some('\r'),
                "BACKSPACE" => Some('\x08'),
                "PAGE" => Some('\x0C'),
                "RUBOUT" => Some('\x7F'),
                "NUL" | "NULL" => Some('\0'),
                up if up.starts_with("U+") => u32::from_str_radix(&up[2..], 16)
                    .ok()
                    .and_then(char::from_u32),
                _ => {
                    let mut it = s.chars();
                    match (it.next(), it.next()) {
                        (Some(c), None) => Some(c),
                        _ => None,
                    }
                }
            };
            Ok(ch.map_or(Value::NIL, Value::from_char))
        });
        self.def_builtin("CHAR-INT", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CHAR-INT requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "CHAR-INT expects a CHARACTER", args[0])
            })? as i64;
            Ok(Value::from_fixnum(c))
        });
        self.def_builtin("CHAR-CODE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CHAR-CODE requires 1 argument", Value::NIL));
            }
            let c = args[0].as_char().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "CHAR-CODE expects a CHARACTER", args[0])
            })? as i64;
            Ok(Value::from_fixnum(c))
        });
        self.def_builtin("CODE-CHAR", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CODE-CHAR requires 1 argument", Value::NIL));
            }
            let code = args[0].as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "CODE-CHAR expects a non-negative integer", args[0])
            })? as u32;
            Ok(char::from_u32(code).map_or(Value::NIL, Value::from_char))
        });
        self.register_char_and_string_comparisons();
        fn string_trim_impl(vm: &mut Vm, args: &[Value], mode: u8) -> Result<Value, crate::ControlSignal> {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "STRING-TRIM requires 2 arguments", Value::NIL));
            }
            let bag: String = if let Some(s) = vm.heap.get_str(args[0]) {
                s
            } else if args[0].is_list() {
                let items = vm.heap.list_to_vec(args[0]).map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))?;
                items.into_iter().filter_map(Value::as_char).collect()
            } else if let Some((_, v_idx)) = args[0].as_vector() {
                match &vm.heap.vectors[v_idx as usize] {
                    SpecializedVector::General(items) => items.iter().copied().filter_map(Value::as_char).collect(),
                    _ => String::new(),
                }
            } else {
                return Err(vm.make_error("TYPE-ERROR", "Expected sequence character-bag", args[0]));
            };
            let s = vm.string_designator_exact(args[1])?;
            let trimmed = match mode {
                0 => s.trim_matches(|c| bag.contains(c)),
                1 => s.trim_start_matches(|c| bag.contains(c)),
                _ => s.trim_end_matches(|c| bag.contains(c)),
            };
            Ok(vm.heap.alloc_mutable_string(trimmed.to_string()))
        }
        self.def_builtin("STRING-TRIM", |vm, args| string_trim_impl(vm, args, 0));
        self.def_builtin("STRING-LEFT-TRIM", |vm, args| string_trim_impl(vm, args, 1));
        self.def_builtin("STRING-RIGHT-TRIM", |vm, args| string_trim_impl(vm, args, 2));
        self.def_builtin("MAKE-STRING", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error("PROGRAM-ERROR", "Invalid arguments to MAKE-STRING", Value::NIL));
            }
            vm.validate_keyword_args(&args[1..], &["INITIAL-ELEMENT", "ELEMENT-TYPE"])?;
            let len = args[0].as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "MAKE-STRING size must be a non-negative integer", args[0])
            })? as usize;
            let mut ch_opt: Option<char> = None;
            for pair in args[1..].as_chunks::<2>().0 {
                if vm.designator_str(pair[0]) == "INITIAL-ELEMENT" && ch_opt.is_none() {
                    ch_opt = Some(pair[1].as_char().ok_or_else(|| {
                        vm.make_error("TYPE-ERROR", ":INITIAL-ELEMENT must be a CHARACTER", pair[1])
                    })?);
                }
            }
            let s: String = std::iter::repeat_n(ch_opt.unwrap_or(' '), len).collect();
            Ok(vm.heap.alloc_mutable_string(s))
        });

        // 4. Sequences, Sets, Trees, Values, Hash-Tables & Pathnames
        self.def_builtin("SUBSTITUTE", |vm, args| {
            vm.eval_seq_substitute_common(args, false, false, false)
        });
        self.def_builtin("SUBSTITUTE-IF", |vm, args| {
            vm.eval_seq_substitute_common(args, true, false, false)
        });
        self.def_builtin("SUBSTITUTE-IF-NOT", |vm, args| {
            vm.eval_seq_substitute_common(args, true, true, false)
        });
        self.def_builtin("NSUBSTITUTE", |vm, args| {
            vm.eval_seq_substitute_common(args, false, false, true)
        });
        self.def_builtin("NSUBSTITUTE-IF", |vm, args| {
            vm.eval_seq_substitute_common(args, true, false, true)
        });
        self.def_builtin("NSUBSTITUTE-IF-NOT", |vm, args| {
            vm.eval_seq_substitute_common(args, true, true, true)
        });
        self.def_builtin("FILL", Vm::eval_seq_fill);
        self.def_builtin("MISMATCH", Vm::eval_seq_mismatch);
        self.def_builtin("MERGE", Vm::eval_seq_merge);
        self.def_builtin("MAP-INTO", Vm::eval_seq_map_into);
        let dedup_fn: crate::BuiltinFn = |vm, args| vm.eval_seq_remove_duplicates(args);
        let set_union: crate::BuiltinFn = |vm, args| vm.eval_list_set_op(args, 0);
        let set_inter: crate::BuiltinFn = |vm, args| vm.eval_list_set_op(args, 1);
        let set_diff: crate::BuiltinFn = |vm, args| vm.eval_list_set_op(args, 2);
        let set_subset: crate::BuiltinFn = |vm, args| vm.eval_list_set_op(args, 3);
        self.def_builtin("UNION", set_union);
        self.def_builtin("NUNION", set_union);
        self.def_builtin("INTERSECTION", set_inter);
        self.def_builtin("NINTERSECTION", set_inter);
        self.def_builtin("SET-DIFFERENCE", set_diff);
        self.def_builtin("NSET-DIFFERENCE", set_diff);
        self.def_builtin("SUBSETP", set_subset);
        self.def_builtin("REMOVE-DUPLICATES", dedup_fn);
        self.def_builtin("DELETE-DUPLICATES", dedup_fn);
        self.def_builtin("SEARCH", |vm, args| {
            if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SEARCH requires 2 sequences and optional keyword pairs",
                    Value::NIL,
                ));
            }
            // Zero-alloc SIMD fast path for non-displaced ASCII strings with default/CHAR=/CHAR-EQUAL test.
            let try_fast_str_search = || -> Option<Option<usize>> {
                let not_displaced = vm.heap.vector_meta.is_empty()
                    || (args[0].as_vector().is_none_or(|(_, idx)| {
                        vm.heap
                            .vector_meta
                            .get(&idx)
                            .is_none_or(|m| m.displaced_to.is_none())
                    }) && args[1].as_vector().is_none_or(|(_, idx)| {
                        vm.heap
                            .vector_meta
                            .get(&idx)
                            .is_none_or(|m| m.displaced_to.is_none())
                    }));
                if !not_displaced {
                    return None;
                }
                let mut from_end: Option<bool> = None;
                let mut start1: Option<usize> = None;
                let mut end1: Option<Option<usize>> = None;
                let mut start2: Option<usize> = None;
                let mut end2: Option<Option<usize>> = None;
                let mut ci: Option<Option<bool>> = None;
                for pair in args[2..].as_chunks::<2>().0 {
                    let kw_sym = rucl_core::SymbolId(pair[0].as_symbol_raw()?);
                    if !vm.heap.symbols.is_keyword(kw_sym) {
                        return None;
                    }
                    let kw = vm.heap.symbols.name(kw_sym);
                    match kw {
                        "FROM-END" => {
                            if from_end.is_none() {
                                from_end = Some(pair[1].is_truthy());
                            }
                        }
                        "START1" => {
                            let n = pair[1].as_fixnum()?;
                            if n < 0 {
                                return None;
                            }
                            if start1.is_none() {
                                start1 = Some(n as usize);
                            }
                        }
                        "END1" => {
                            let v = if pair[1].is_nil() {
                                None
                            } else {
                                let n = pair[1].as_fixnum()?;
                                if n < 0 {
                                    return None;
                                }
                                Some(n as usize)
                            };
                            if end1.is_none() {
                                end1 = Some(v);
                            }
                        }
                        "START2" => {
                            let n = pair[1].as_fixnum()?;
                            if n < 0 {
                                return None;
                            }
                            if start2.is_none() {
                                start2 = Some(n as usize);
                            }
                        }
                        "END2" => {
                            let v = if pair[1].is_nil() {
                                None
                            } else {
                                let n = pair[1].as_fixnum()?;
                                if n < 0 {
                                    return None;
                                }
                                Some(n as usize)
                            };
                            if end2.is_none() {
                                end2 = Some(v);
                            }
                        }
                        "TEST" => {
                            if ci.is_none() {
                                if pair[1].is_nil() {
                                    ci = Some(Some(false));
                                } else {
                                    let fn_val = if let Some(s) = pair[1].as_symbol_raw() {
                                        vm.heap.symbols.get(rucl_core::SymbolId(s)).function
                                    } else {
                                        pair[1]
                                    };
                                    let (1, b_idx) = fn_val.as_function()? else {
                                        return None;
                                    };
                                    let bname = vm.builtins.get(b_idx as usize)?.0;
                                    let is_ci = match bname {
                                        "CHAR=" | "EQL" | "EQ" | "EQUAL" => false,
                                        "CHAR-EQUAL" | "EQUALP" => true,
                                        _ => return None,
                                    };
                                    ci = Some(Some(is_ci));
                                }
                            }
                        }
                        "KEY" => {
                            if !pair[1].is_nil() {
                                return None;
                            }
                        }
                        _ => return None,
                    }
                }
                let from_end = from_end.unwrap_or(false);
                let case_insensitive = ci.flatten().unwrap_or(false);
                let sub_active = vm.heap.vector_active_len(args[0]);
                let hay_active = vm.heap.vector_active_len(args[1]);
                let sub_s = vm.heap.get_str(args[0])?;
                let hay_s = vm.heap.get_str(args[1])?;
                if !sub_s.is_ascii() || !hay_s.is_ascii() {
                    return None;
                }
                let sub_all = sub_s.as_bytes();
                let hay_all = hay_s.as_bytes();
                let sub_len = sub_active.unwrap_or(sub_all.len()).min(sub_all.len());
                let hay_len = hay_active.unwrap_or(hay_all.len()).min(hay_all.len());
                let s1 = start1.unwrap_or(0);
                let e1 = end1.flatten().unwrap_or(sub_len);
                let s2 = start2.unwrap_or(0);
                let e2 = end2.flatten().unwrap_or(hay_len);
                if s1 > e1 || e1 > sub_len || s2 > e2 || e2 > hay_len {
                    return None;
                }
                let sub = &sub_all[s1..e1];
                let hay = &hay_all[s2..e2];
                if sub.is_empty() {
                    return Some(Some(if from_end { e2 } else { s2 }));
                }
                if sub.len() > hay.len() {
                    return Some(None);
                }
                let pos = if !case_insensitive {
                    if !from_end {
                        if sub.len() == 1 {
                            memchr::memchr(sub[0], hay)
                        } else {
                            memchr::memmem::find(hay, sub)
                        }
                    } else if sub.len() == 1 {
                        memchr::memrchr(sub[0], hay)
                    } else {
                        memchr::memmem::rfind(hay, sub)
                    }
                } else {
                    let b0_lo = sub[0].to_ascii_lowercase();
                    let b0_hi = sub[0].to_ascii_uppercase();
                    let max_i = hay.len() - sub.len();
                    if !from_end {
                        let mut cur = 0;
                        let mut found = None;
                        while cur <= max_i {
                            let Some(rel) = memchr::memchr2(b0_lo, b0_hi, &hay[cur..=max_i]) else {
                                break;
                            };
                            let idx = cur + rel;
                            if hay[idx..idx + sub.len()].eq_ignore_ascii_case(sub) {
                                found = Some(idx);
                                break;
                            }
                            cur = idx + 1;
                        }
                        found
                    } else {
                        let mut found = None;
                        let mut cur = max_i + 1;
                        while cur > 0 {
                            let Some(idx) = memchr::memrchr2(b0_lo, b0_hi, &hay[..cur]) else {
                                break;
                            };
                            if hay[idx..idx + sub.len()].eq_ignore_ascii_case(sub) {
                                found = Some(idx);
                                break;
                            }
                            cur = idx;
                        }
                        found
                    }
                };
                Some(pos.map(|rel| s2 + rel))
            };
            if let Some(res) = try_fast_str_search() {
                vm.clear_stale_mv();
                return Ok(res.map_or(Value::NIL, |p| Value::from_fixnum(p as i64)));
            }
            vm.validate_keyword_args(
                &args[2..],
                &[
                    "FROM-END",
                    "TEST",
                    "TEST-NOT",
                    "KEY",
                    "START1",
                    "END1",
                    "START2",
                    "END2",
                ],
            )?;
            let mut from_end: Option<bool> = None;
            let mut start1_val: Option<Value> = None;
            let mut end1_val: Option<Value> = None;
            let mut start2_val: Option<Value> = None;
            let mut end2_val: Option<Value> = None;
            let mut test_fn: Option<Option<Value>> = None;
            let mut test_not_fn: Option<Option<Value>> = None;
            let mut key_fn: Option<Option<Value>> = None;
            for pair in args.get(2..).unwrap_or(&[]).chunks(2) {
                if pair.len() != 2 {
                    break;
                }
                match vm.designator_str(pair[0]).as_str() {
                    "FROM-END" => {
                        if from_end.is_none() {
                            from_end = Some(pair[1].is_truthy());
                        }
                    }
                    "START1" => {
                        if start1_val.is_none() {
                            start1_val = Some(pair[1]);
                        }
                    }
                    "END1" => {
                        if end1_val.is_none() {
                            end1_val = Some(pair[1]);
                        }
                    }
                    "START2" => {
                        if start2_val.is_none() {
                            start2_val = Some(pair[1]);
                        }
                    }
                    "END2" => {
                        if end2_val.is_none() {
                            end2_val = Some(pair[1]);
                        }
                    }
                    "TEST" => {
                        if test_fn.is_none() {
                            test_fn = Some(if pair[1].is_nil() {
                                None
                            } else {
                                Some(pair[1])
                            });
                        }
                    }
                    "TEST-NOT" => {
                        if test_not_fn.is_none() {
                            test_not_fn = Some(if pair[1].is_nil() {
                                None
                            } else {
                                Some(pair[1])
                            });
                        }
                    }
                    "KEY" => {
                        if key_fn.is_none() {
                            key_fn = Some(if pair[1].is_nil() {
                                None
                            } else {
                                Some(pair[1])
                            });
                        }
                    }
                    _ => {}
                }
            }
            let from_end = from_end.unwrap_or(false);
            let test_fn = test_fn.flatten();
            let test_not_fn = test_not_fn.flatten();
            let key_fn = key_fn.flatten();
            if test_fn.is_some() && test_not_fn.is_some() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SEARCH cannot specify both :TEST and :TEST-NOT",
                    Value::NIL,
                ));
            }
            let seq_to_vec =
                |vm: &mut Vm, seq: Value| -> Result<Vec<Value>, crate::ControlSignal> {
                    if seq.is_list() {
                        return vm
                            .heap
                            .list_to_vec(seq)
                            .map_err(|m| vm.make_error("TYPE-ERROR", &m, seq));
                    }
                    if let Some(s) = vm.heap.get_str(seq) {
                        let active = vm
                            .heap
                            .vector_active_len(seq)
                            .unwrap_or_else(|| s.chars().count());
                        return Ok(s.chars().take(active).map(Value::from_char).collect());
                    }
                    if let Some((_, v_idx)) = seq.as_vector() {
                        let active = vm.heap.vector_active_len(seq).unwrap_or(0);
                        return match vm.heap.vectors[v_idx as usize].clone() {
                            rucl_core::SpecializedVector::General(v) => {
                                Ok(v.into_iter().take(active).collect())
                            }
                            rucl_core::SpecializedVector::GeneralSlice { .. } => Ok(vm
                                .heap
                                .vectors
                                .general_at(v_idx as usize)
                                .unwrap_or(&[])
                                .iter()
                                .take(active)
                                .copied()
                                .collect()),
                            rucl_core::SpecializedVector::I32(v) => Ok(v
                                .into_iter()
                                .take(active)
                                .map(|n| Value::from_fixnum(i64::from(n)))
                                .collect()),
                            rucl_core::SpecializedVector::U8(v) => Ok(v
                                .into_iter()
                                .take(active)
                                .map(|n| Value::from_fixnum(i64::from(n)))
                                .collect()),
                            rucl_core::SpecializedVector::F64(v) => Ok(v
                                .into_iter()
                                .take(active)
                                .map(|f| vm.heap.alloc_f64(f))
                                .collect()),
                            rucl_core::SpecializedVector::String(_)
                            | rucl_core::SpecializedVector::StringSlice { .. } => Ok(Vec::new()),
                        };
                    }
                    Err(vm.make_error("TYPE-ERROR", "Expected SEQUENCE", seq))
                };
            let sub_all = seq_to_vec(vm, args[0])?;
            let seq_all = seq_to_vec(vm, args[1])?;
            let (s1, e1) = vm.parse_seq_bounds(sub_all.len(), start1_val, end1_val, args[0])?;
            let (s2, e2) = vm.parse_seq_bounds(seq_all.len(), start2_val, end2_val, args[1])?;
            let sub = &sub_all[s1..e1];
            let hay = &seq_all[s2..e2];
            if sub.is_empty() {
                vm.clear_stale_mv();
                return Ok(Value::from_fixnum(if from_end {
                    e2 as i64
                } else {
                    s2 as i64
                }));
            }
            if sub.len() > hay.len() {
                vm.clear_stale_mv();
                return Ok(Value::NIL);
            }
            let max_i = hay.len() - sub.len();
            let mut env = crate::LexicalEnv::new();
            let mut sub_keyed = sub.to_vec();
            let mut hay_keyed = hay.to_vec();
            if let Some(kf) = key_fn {
                for v in &mut sub_keyed {
                    *v = vm.apply_function(kf, &[*v], &mut env)?;
                }
                for v in &mut hay_keyed {
                    *v = vm.apply_function(kf, &[*v], &mut env)?;
                }
            }
            let indices: Box<dyn Iterator<Item = usize>> = if from_end {
                Box::new((0..=max_i).rev())
            } else {
                Box::new(0..=max_i)
            };
            for i in indices {
                let mut matched = true;
                for j in 0..sub_keyed.len() {
                    let eq = if let Some(tf) = test_fn {
                        vm.apply_function(tf, &[sub_keyed[j], hay_keyed[i + j]], &mut env)?
                            .is_truthy()
                    } else if let Some(tnf) = test_not_fn {
                        !vm.apply_function(tnf, &[sub_keyed[j], hay_keyed[i + j]], &mut env)?
                            .is_truthy()
                    } else {
                        vm.values_eql(sub_keyed[j], hay_keyed[i + j])
                    };
                    if !eq {
                        matched = false;
                        break;
                    }
                }
                if matched {
                    vm.clear_stale_mv();
                    return Ok(Value::from_fixnum((s2 + i) as i64));
                }
            }
            vm.clear_stale_mv();
            Ok(Value::NIL)
        });
        self.def_builtin("VALUES-LIST", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "VALUES-LIST requires 1 argument", Value::NIL));
            }
            let items = vm
                .heap
                .list_to_vec(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))?;
            let first = items.first().copied().unwrap_or(Value::NIL);
            vm.multiple_values_zero = items.is_empty();
            vm.multiple_values = items;
            Ok(first)
        });
        self.def_builtin("MAPHASH", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "MAPHASH requires 2 arguments", Value::NIL));
            }
            let fn_val = args[0];
            let Some(ht_id) = vm.heap.hash_table_id(args[1]) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", args[1]));
            };
            let mut entries = std::mem::take(&mut vm.maphash_scratch);
            entries.clear();
            entries.extend(vm.heap.hash_tables[ht_id].iter());
            let res = vm.map_2arg_pairs(fn_val, &entries);
            entries.clear();
            if entries.capacity() >= vm.maphash_scratch.capacity() {
                vm.maphash_scratch = entries;
            }
            res?;
            Ok(Value::NIL)
        });
        self.def_builtin("CLRHASH", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CLRHASH requires 1 argument", Value::NIL));
            }
            let Some(ht_id) = vm.heap.hash_table_id(args[0]) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", args[0]));
            };
            vm.heap.hash_tables[ht_id].clear();
            vm.heap.hash_table_dirty.push(ht_id as u32);
            Ok(args[0])
        });
        self.def_builtin("SXHASH", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SXHASH requires 1 argument", Value::NIL));
            }
            fn sxhash_val(vm: &Vm, v: Value, depth: usize) -> u64 {
                if depth > 8 {
                    return 0x9E37_79B9_7F4A_7C15;
                }
                let mix = |x: u64| -> u64 {
                    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
                    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                    z ^ (z >> 31)
                };
                if let Some(sr) = v.as_symbol_raw() {
                    let name = vm.heap.symbols.name(SymbolId(sr));
                    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                    for b in name.bytes() {
                        h ^= u64::from(b);
                        h = h.wrapping_mul(0x0100_0000_01b3);
                    }
                    return mix(h ^ 0x517B_0001);
                }
                if let Some(ch) = v.as_char() {
                    return mix(u64::from(ch as u32) ^ 0xC4A7_0002);
                }
                if let Some(f) = vm.heap.get_real_f64(v) {
                    let norm = if f == 0.0 { 0.0 } else { f };
                    return mix(norm.to_bits() ^ 0x4E50_0003);
                }
                if let Some((re, im)) = vm.heap.get_complex(v) {
                    return mix(sxhash_val(vm, re, depth + 1) ^ sxhash_val(vm, im, depth + 1).rotate_left(19));
                }
                if let Some(s) = vm.heap.get_str(v) {
                    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                    for b in s.bytes() {
                        h ^= u64::from(b);
                        h = h.wrapping_mul(0x0100_0000_01b3);
                    }
                    return mix(h ^ 0x5721_0004);
                }
                if let Some(cid) = v.as_cons() {
                    let h1 = sxhash_val(vm, vm.heap.conses.car(cid), depth + 1);
                    let h2 = sxhash_val(vm, vm.heap.conses.cdr(cid), depth + 1);
                    return mix(h1 ^ h2.rotate_left(23) ^ 0xC0C5_0005);
                }
                if let Some((5, idx)) = v.as_vector()
                    && let Some(rucl_core::SpecializedVector::U8(bits)) = vm.heap.vectors.get(idx as usize)
                {
                    let len = vm.heap.vector_active_len(v).unwrap_or(bits.len());
                    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                    for &b in bits.iter().take(len) {
                        h ^= u64::from(b & 1);
                        h = h.wrapping_mul(0x0100_0000_01b3);
                    }
                    return mix(h ^ (len as u64));
                }
                if v.as_vector().is_some() {
                    let dims = vm.heap.vector_dimensions(v);
                    let len = vm.heap.vector_total_size(v).unwrap_or(0) as u64;
                    let rank = dims.map_or(1, <[usize]>::len) as u64;
                    return mix(len ^ (rank << 32) ^ 0xA22A_0006);
                }
                if let Some((cid, _)) = vm.instance_class_and_idx(v) {
                    return mix(u64::from(cid.0) ^ 0x1B57_0007);
                }
                mix(v.0)
            }
            let h = sxhash_val(vm, args[0], 0);
            Ok(Value::from_fixnum((h & 0x0FFF_FFFF_FFFF_FFFF) as i64))
        });
        self.def_builtin("FDEFINITION", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FDEFINITION requires 1 argument",
                    Value::NIL,
                ));
            }
            let spec = args[0];
            let Some((is_setf, base_sym)) = vm.parse_fn_specifier(spec) else {
                return Err(vm.make_error("TYPE-ERROR", "Invalid function name", spec));
            };
            let f = if is_setf {
                vm.setf_functions
                    .get(&base_sym)
                    .copied()
                    .unwrap_or(Value::UNBOUND)
            } else {
                vm.heap.symbols.get(base_sym).function
            };
            if f == Value::UNBOUND {
                if !is_setf
                    && vm.heap.symbols.get(base_sym).package == vm.heap.symbols.cl_pkg
                    && matches!(
                        vm.heap.symbols.name(base_sym),
                        "BLOCK"
                            | "CATCH"
                            | "EVAL-WHEN"
                            | "FLET"
                            | "FUNCTION"
                            | "GO"
                            | "IF"
                            | "LABELS"
                            | "LET"
                            | "LET*"
                            | "LOAD-TIME-VALUE"
                            | "LOCALLY"
                            | "MACROLET"
                            | "MULTIPLE-VALUE-CALL"
                            | "MULTIPLE-VALUE-PROG1"
                            | "PROGN"
                            | "PROGV"
                            | "QUOTE"
                            | "RETURN-FROM"
                            | "SETQ"
                            | "SYMBOL-MACROLET"
                            | "TAGBODY"
                            | "THE"
                            | "THROW"
                            | "UNWIND-PROTECT"
                    )
                {
                    Ok(vm.builtin_macro_stub)
                } else {
                    Err(vm.make_error("UNDEFINED-FUNCTION", "Undefined function", spec))
                }
            } else {
                Ok(f)
            }
        });
        fn validate_kwargs(
            vm: &Vm,
            kw_args: &[Value],
            allowed: &[&str],
        ) -> Result<(), crate::ControlSignal> {
            if !kw_args.len().is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "Odd number of keyword arguments",
                    Value::NIL,
                ));
            }
            let aok = kw_args
                .chunks(2)
                .find(|p| {
                    p[0].as_symbol_raw().is_some_and(|sr| {
                        let s = SymbolId(sr);
                        vm.heap.symbols.is_keyword(s)
                            && vm.heap.symbols.name(s) == "ALLOW-OTHER-KEYS"
                    })
                })
                .is_some_and(|p| !p[1].is_nil());
            for pair in kw_args.chunks(2) {
                if aok {
                    continue;
                }
                let k = pair[0];
                let Some(sr) = k.as_symbol_raw() else {
                    return Err(vm.make_error(
                        "PROGRAM-ERROR",
                        "Keyword argument name must be a symbol",
                        k,
                    ));
                };
                let s = SymbolId(sr);
                let name = vm.heap.symbols.name(s);
                if !vm.heap.symbols.is_keyword(s) {
                    return Err(vm.make_error(
                        "PROGRAM-ERROR",
                        &format!("Expected keyword argument, got {name}"),
                        k,
                    ));
                }
                if name != "ALLOW-OTHER-KEYS" && !allowed.contains(&name) {
                    return Err(vm.make_error(
                        "PROGRAM-ERROR",
                        &format!("Unknown keyword argument :{name}"),
                        k,
                    ));
                }
            }
            Ok(())
        }
        fn apply_pathname_case(
            vm: &mut Vm,
            v: Value,
            to_common: bool,
            is_logical: bool,
        ) -> Value {
            if !to_common || is_logical {
                return v;
            }
            if let Some(s) = vm.is_real_str(v).then(|| vm.heap.get_str(v)).flatten() {
                let has_up = s.bytes().any(|b| b.is_ascii_uppercase());
                let has_lo = s.bytes().any(|b| b.is_ascii_lowercase());
                if has_lo && !has_up {
                    return vm.heap.alloc_str(&s.to_ascii_uppercase());
                } else if has_up && !has_lo {
                    return vm.heap.alloc_str(&s.to_ascii_lowercase());
                }
            } else if v.is_cons()
                && let Ok(items) = vm.heap.list_to_vec(v)
            {
                let conv: Vec<Value> = items
                    .into_iter()
                    .map(|it| apply_pathname_case(vm, it, to_common, is_logical))
                    .collect();
                return vm.heap.list(&conv);
            }
            v
        }
        fn pathname_comp_is_wild(vm: &Vm, v: Value) -> bool {
            if let Some(sr) = v.as_symbol_raw() {
                let name = vm.heap.symbols.name(SymbolId(sr));
                return matches!(name, "WILD" | "WILD-INFERIORS");
            }
            if vm.is_real_str(v)
                && let Some(s) = vm.heap.get_str(v)
            {
                return s.contains('*') || s.contains('?');
            }
            if let Ok(items) = vm.heap.list_to_vec(v) {
                return items.into_iter().any(|it| pathname_comp_is_wild(vm, it));
            }
            false
        }
        fn validate_pathname_case_arg(
            vm: &mut Vm,
            kw_args: &[Value],
        ) -> Result<bool, crate::ControlSignal> {
            for pair in kw_args.chunks(2) {
                if pair[0].as_symbol_raw().is_some_and(|sr| {
                    let s = SymbolId(sr);
                    vm.heap.symbols.is_keyword(s) && vm.heap.symbols.name(s) == "CASE"
                }) {
                    return match pair[1]
                        .as_symbol_raw()
                        .filter(|&sr| vm.heap.symbols.is_keyword(SymbolId(sr)))
                        .map(|sr| vm.heap.symbols.name(SymbolId(sr)))
                    {
                        Some("LOCAL") => Ok(false),
                        Some("COMMON") => Ok(true),
                        _ => {
                            let exp = vm.heap.symbols.intern_cl("SYMBOL");
                            Err(vm.make_type_error_with_expected(
                                pair[1],
                                exp,
                                ":CASE must be :LOCAL or :COMMON",
                            ))
                        }
                    };
                }
            }
            Ok(false)
        }
        self.def_builtin("NAMESTRING", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "NAMESTRING requires 1 argument",
                    Value::NIL,
                ));
            }
            let pn = vm.pathname_from_designator(args[0])?;
            let s = vm.pathname_to_namestring(pn).unwrap_or_default();
            Ok(vm.heap.alloc_str(&s))
        });
        self.def_builtin("HOST-NAMESTRING", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "HOST-NAMESTRING requires 1 argument",
                    Value::NIL,
                ));
            }
            let pn = vm.pathname_from_designator(args[0])?;
            let host = vm
                .pathname_slots(pn)
                .and_then(|s| vm.heap.get_str(s[0]))
                .unwrap_or_default();
            Ok(vm.heap.alloc_str(&host))
        });
        self.def_builtin("ENOUGH-NAMESTRING", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ENOUGH-NAMESTRING requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let p_pn = vm.pathname_from_designator(args[0])?;
            let p = vm.pathname_to_namestring(p_pn).unwrap_or_default();
            let def_pn = match args.get(1).copied() {
                Some(d) => vm.pathname_from_designator(d)?,
                None => vm.resolve_dpd_pathname(),
            };
            let def = vm.pathname_to_namestring(def_pn).unwrap_or_default();
            let enough = if !def.is_empty() && p.starts_with(&def) {
                &p[def.len()..]
            } else if let Some((ddir, _, _)) = (!def.is_empty()).then(|| split_posix_path(&def))
                && let Some(dir) = ddir
                && p.starts_with(&dir)
            {
                &p[dir.len()..]
            } else {
                &p
            };
            Ok(vm.heap.alloc_str(enough))
        });
        self.def_builtin("WILD-PATHNAME-P", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "WILD-PATHNAME-P requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let pn = vm.pathname_from_designator(args[0])?;
            let slots = vm.pathname_slots(pn).unwrap_or([Value::NIL; 6]);
            let wild = match args.get(1).copied() {
                None | Some(Value::NIL) => slots.iter().any(|&v| pathname_comp_is_wild(vm, v)),
                Some(fk) => match vm.designator_str(fk).as_str() {
                    "HOST" => pathname_comp_is_wild(vm, slots[0]),
                    "DEVICE" => pathname_comp_is_wild(vm, slots[1]),
                    "DIRECTORY" => pathname_comp_is_wild(vm, slots[2]),
                    "NAME" => pathname_comp_is_wild(vm, slots[3]),
                    "TYPE" => pathname_comp_is_wild(vm, slots[4]),
                    "VERSION" => pathname_comp_is_wild(vm, slots[5]),
                    _ => {
                        return Err(vm.make_error(
                            "TYPE-ERROR",
                            "Invalid field-key in WILD-PATHNAME-P",
                            fk,
                        ));
                    }
                },
            };
            Ok(if wild { Value::T } else { Value::NIL })
        });
        self.def_builtin("PARSE-NAMESTRING", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PARSE-NAMESTRING requires at least 1 argument",
                    Value::NIL,
                ));
            }
            if args.len() > 3 {
                validate_kwargs(vm, &args[3..], &["START", "END", "JUNK-ALLOWED"])?;
            }
            let thing = args[0];
            if !vm.is_real_str(thing) {
                let pn = vm.pathname_from_designator(thing)?;
                let pos = Value::from_fixnum(0);
                vm.multiple_values = vec![pn, pos];
                return Ok(pn);
            }
            let s = vm.heap.get_str(thing).unwrap_or_default();
            let chars: Vec<char> = s.chars().collect();
            let mut start_val: Option<Value> = None;
            let mut end_val: Option<Value> = None;
            if args.len() > 3 {
                for pair in args[3..].as_chunks::<2>().0 {
                    match vm.designator_str(pair[0]).as_str() {
                        "START" => start_val = Some(pair[1]),
                        "END" => end_val = Some(pair[1]),
                        _ => {}
                    }
                }
            }
            let (start, end) = vm.parse_seq_bounds(chars.len(), start_val, end_val, thing)?;
            let sub: String = chars[start..end].iter().collect();
            let pval = vm.parse_pathname_str(&sub);
            if let Some(&host_arg) = args.get(1)
                && !host_arg.is_nil()
            {
                let pn_host = vm.pathname_slots(pval).map_or(Value::NIL, |sl| sl[0]);
                if !vm.values_equal(pn_host, host_arg) {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Host does not match parsed namestring in PARSE-NAMESTRING",
                        thing,
                    ));
                }
            }
            let pos = Value::from_fixnum(end as i64);
            vm.multiple_values = vec![pval, pos];
            Ok(pval)
        });
        self.def_builtin("FILE-NAMESTRING", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FILE-NAMESTRING requires 1 argument",
                    Value::NIL,
                ));
            }
            let pn = vm.pathname_from_designator(args[0])?;
            let logical = vm.is_logical_pathname_val(pn);
            let slots = vm.pathname_slots(pn).unwrap_or([Value::NIL; 6]);
            let mut out = String::new();
            if let Some(n) = vm.pathname_comp_to_str(slots[3], logical) {
                out.push_str(&n);
            }
            if let Some(t) = vm.pathname_comp_to_str(slots[4], logical) {
                out.push('.');
                out.push_str(&t);
            }
            Ok(vm.heap.alloc_str(&out))
        });
        self.def_builtin("DIRECTORY-NAMESTRING", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "DIRECTORY-NAMESTRING requires 1 argument",
                    Value::NIL,
                ));
            }
            let pn = vm.pathname_from_designator(args[0])?;
            let logical = vm.is_logical_pathname_val(pn);
            let slots = vm.pathname_slots(pn).unwrap_or([Value::NIL; 6]);
            let mut out = String::new();
            if let Ok(segs) = vm.heap.list_to_vec(slots[2])
                && !segs.is_empty()
            {
                let is_abs = segs[0]
                    .as_symbol_raw()
                    .is_some_and(|sr| vm.heap.symbols.name(SymbolId(sr)) == "ABSOLUTE");
                if logical {
                    if !is_abs {
                        out.push(';');
                    }
                    for &seg in &segs[1..] {
                        if let Some(s) = vm.pathname_comp_to_str(seg, true) {
                            out.push_str(&s);
                            out.push(';');
                        }
                    }
                } else {
                    if is_abs {
                        out.push('/');
                    }
                    for &seg in &segs[1..] {
                        if let Some(s) = vm.pathname_comp_to_str(seg, false) {
                            out.push_str(&s);
                            out.push('/');
                        }
                    }
                }
            }
            Ok(vm.heap.alloc_str(&out))
        });
        {
            let default_dir = std::env::current_dir().map_or_else(
                |_| "/".to_string(),
                |p| {
                    let mut s = p.to_string_lossy().into_owned();
                    if !s.ends_with('/') {
                        s.push('/');
                    }
                    s
                },
            );
            let dpd = self.parse_pathname_str(&default_dir);
            let dpd_sym = self.heap.symbols.intern_cl("*DEFAULT-PATHNAME-DEFAULTS*");
            if let Some(sid) = dpd_sym.as_symbol_raw() {
                let s = SymbolId(sid);
                self.heap.symbols.set_val(s, dpd);
                self.heap.symbols.get_mut(s).is_special = true;
            }
            for var in [
                "*LOAD-PATHNAME*",
                "*LOAD-TRUENAME*",
                "*LOAD-VERBOSE*",
                "*LOAD-PRINT*",
                "*COMPILE-VERBOSE*",
                "*COMPILE-PRINT*",
                "*COMPILE-FILE-PATHNAME*",
                "*COMPILE-FILE-TRUENAME*",
            ] {
                let sym = self.heap.symbols.intern_cl(var);
                if let Some(sid) = sym.as_symbol_raw() {
                    let s = SymbolId(sid);
                    self.heap.symbols.set_val(s, Value::NIL);
                    self.heap.symbols.get_mut(s).is_special = true;
                }
            }
        }
        self.def_builtin("PATHNAME", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "PATHNAME requires 1 argument", Value::NIL));
            }
            vm.pathname_from_designator(args[0])
        });
        self.def_builtin("PATHNAMEP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "PATHNAMEP requires 1 argument", Value::NIL));
            }
            Ok(if vm.is_pathname_val(args[0]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("PATHNAME-HOST", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "PATHNAME-HOST requires at least 1 argument", Value::NIL));
            }
            validate_kwargs(vm, &args[1..], &["CASE"])?;
            let to_common = validate_pathname_case_arg(vm, &args[1..])?;
            let pn = vm.pathname_from_designator(args[0])?;
            let is_log = vm.is_logical_pathname_val(pn);
            let v = vm.pathname_slots(pn).map_or(Value::NIL, |s| s[0]);
            Ok(apply_pathname_case(vm, v, to_common, is_log))
        });
        self.def_builtin("PATHNAME-DEVICE", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "PATHNAME-DEVICE requires at least 1 argument", Value::NIL));
            }
            validate_kwargs(vm, &args[1..], &["CASE"])?;
            let to_common = validate_pathname_case_arg(vm, &args[1..])?;
            let pn = vm.pathname_from_designator(args[0])?;
            let is_log = vm.is_logical_pathname_val(pn);
            let v = vm.pathname_slots(pn).map_or(Value::NIL, |s| s[1]);
            Ok(apply_pathname_case(vm, v, to_common, is_log))
        });
        self.def_builtin("PATHNAME-VERSION", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "PATHNAME-VERSION requires 1 argument", Value::NIL));
            }
            let pn = vm.pathname_from_designator(args[0])?;
            Ok(vm.pathname_slots(pn).map_or(Value::NIL, |s| s[5]))
        });
        self.def_builtin("PATHNAME-DIRECTORY", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "PATHNAME-DIRECTORY requires at least 1 argument", Value::NIL));
            }
            validate_kwargs(vm, &args[1..], &["CASE"])?;
            let to_common = validate_pathname_case_arg(vm, &args[1..])?;
            let pn = vm.pathname_from_designator(args[0])?;
            let is_log = vm.is_logical_pathname_val(pn);
            let v = vm.pathname_slots(pn).map_or(Value::NIL, |s| s[2]);
            Ok(apply_pathname_case(vm, v, to_common, is_log))
        });
        self.def_builtin("PATHNAME-NAME", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "PATHNAME-NAME requires at least 1 argument", Value::NIL));
            }
            validate_kwargs(vm, &args[1..], &["CASE"])?;
            let to_common = validate_pathname_case_arg(vm, &args[1..])?;
            let pn = vm.pathname_from_designator(args[0])?;
            let is_log = vm.is_logical_pathname_val(pn);
            let v = vm.pathname_slots(pn).map_or(Value::NIL, |s| s[3]);
            Ok(apply_pathname_case(vm, v, to_common, is_log))
        });
        self.def_builtin("PATHNAME-TYPE", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "PATHNAME-TYPE requires at least 1 argument", Value::NIL));
            }
            validate_kwargs(vm, &args[1..], &["CASE"])?;
            let to_common = validate_pathname_case_arg(vm, &args[1..])?;
            let pn = vm.pathname_from_designator(args[0])?;
            let is_log = vm.is_logical_pathname_val(pn);
            let v = vm.pathname_slots(pn).map_or(Value::NIL, |s| s[4]);
            Ok(apply_pathname_case(vm, v, to_common, is_log))
        });
        self.def_builtin("MAKE-PATHNAME", |vm, args| {
            validate_kwargs(
                vm,
                args,
                &[
                    "HOST",
                    "DEVICE",
                    "DIRECTORY",
                    "NAME",
                    "TYPE",
                    "VERSION",
                    "DEFAULTS",
                    "CASE",
                ],
            )?;
            let from_common = validate_pathname_case_arg(vm, args)?;
            let normalize_make_str = |vm: &mut Vm, s: &str, is_log: bool| -> Value {
                if is_log {
                    vm.heap.alloc_str(&s.to_ascii_uppercase())
                } else if from_common {
                    let has_up = s.bytes().any(|b| b.is_ascii_uppercase());
                    let has_lo = s.bytes().any(|b| b.is_ascii_lowercase());
                    if has_up && !has_lo {
                        vm.heap.alloc_str(&s.to_ascii_lowercase())
                    } else if has_lo && !has_up {
                        vm.heap.alloc_str(&s.to_ascii_uppercase())
                    } else {
                        vm.heap.alloc_str(s)
                    }
                } else {
                    vm.heap.alloc_str(s)
                }
            };
            let mut def_opt: Option<Value> = None;
            let mut host_arg: Option<Value> = None;
            let mut dev_arg: Option<Value> = None;
            let mut dir_arg: Option<Value> = None;
            let mut name_arg: Option<Value> = None;
            let mut type_arg: Option<Value> = None;
            let mut ver_arg: Option<Value> = None;
            for pair in args.as_chunks::<2>().0 {
                match vm.designator_str(pair[0]).as_str() {
                    "DEFAULTS" if def_opt.is_none() => def_opt = Some(pair[1]),
                    "HOST" if host_arg.is_none() => host_arg = Some(pair[1]),
                    "DEVICE" if dev_arg.is_none() => dev_arg = Some(pair[1]),
                    "DIRECTORY" if dir_arg.is_none() => dir_arg = Some(pair[1]),
                    "NAME" if name_arg.is_none() => name_arg = Some(pair[1]),
                    "TYPE" if type_arg.is_none() => type_arg = Some(pair[1]),
                    "VERSION" if ver_arg.is_none() => ver_arg = Some(pair[1]),
                    _ => {}
                }
            }
            let def_pn = if let Some(d) = def_opt {
                vm.pathname_from_designator(d)?
            } else {
                let dpd = vm.resolve_dpd_pathname();
                let dhost = vm.pathname_slots(dpd).map_or(Value::NIL, |s| s[0]);
                let log = vm.is_logical_pathname_val(dpd);
                vm.alloc_pathname(log, [dhost, Value::NIL, Value::NIL, Value::NIL, Value::NIL, Value::NIL])
            };
            let [mut host, mut dev, mut dir, mut name, mut ty, mut ver] =
                vm.pathname_slots(def_pn).unwrap_or([Value::NIL; 6]);
            if let Some(h) = host_arg {
                host = if h.is_nil() {
                    Value::NIL
                } else if vm.is_real_str(h)
                    && let Some(hs) = vm.heap.get_str(h)
                {
                    let up = hs.to_ascii_uppercase();
                    if vm.logical_hosts.contains_key(&up) {
                        vm.heap.alloc_str(&up)
                    } else {
                        vm.heap.alloc_str(&hs)
                    }
                } else if h.as_symbol_raw().is_some() && vm.designator_str(h) == "UNSPECIFIC" {
                    vm.heap.symbols.intern(":UNSPECIFIC")
                } else {
                    return Err(vm.make_error("TYPE-ERROR", "Invalid :HOST in MAKE-PATHNAME", h));
                };
            }
            let is_logical = vm
                .heap
                .get_str(host)
                .is_some_and(|hs| vm.logical_hosts.contains_key(&hs.to_ascii_uppercase()));
            if let Some(dv) = dev_arg {
                dev = if dv.is_nil() {
                    Value::NIL
                } else if dv.as_symbol_raw().is_some()
                    && matches!(vm.designator_str(dv).as_str(), "UNSPECIFIC" | "WILD")
                {
                    dv
                } else if vm.is_real_str(dv)
                    && let Some(s) = vm.heap.get_str(dv)
                {
                    normalize_make_str(vm, &s, is_logical)
                } else {
                    return Err(vm.make_error("TYPE-ERROR", "Invalid :DEVICE in MAKE-PATHNAME", dv));
                };
            }
            if let Some(dr) = dir_arg {
                dir = if dr.is_nil() {
                    Value::NIL
                } else if vm.is_real_str(dr)
                    && let Some(s) = vm.heap.get_str(dr)
                {
                    let abs = vm.heap.symbols.intern(":ABSOLUTE");
                    let seg = normalize_make_str(vm, &s, is_logical);
                    vm.heap.list(&[abs, seg])
                } else if dr.as_symbol_raw().is_some()
                    && matches!(vm.designator_str(dr).as_str(), "WILD" | "UNSPECIFIC")
                {
                    if vm.designator_str(dr) == "WILD" {
                        let abs = vm.heap.symbols.intern(":ABSOLUTE");
                        let wi = vm.heap.symbols.intern(":WILD-INFERIORS");
                        vm.heap.list(&[abs, wi])
                    } else {
                        vm.heap.symbols.intern(":UNSPECIFIC")
                    }
                } else if dr.is_cons() {
                    let parts = vm
                        .heap
                        .list_to_vec(dr)
                        .map_err(|m| vm.make_error("TYPE-ERROR", &m, dr))?;
                    if parts.is_empty() {
                        Value::NIL
                    } else {
                        let head_name = parts[0]
                            .as_symbol_raw()
                            .filter(|&sr| vm.heap.symbols.is_keyword(SymbolId(sr)))
                            .map(|sr| vm.heap.symbols.name(SymbolId(sr)));
                        let is_abs = match head_name {
                            Some("ABSOLUTE") => true,
                            Some("RELATIVE") => false,
                            _ => {
                                return Err(vm.make_error(
                                    "TYPE-ERROR",
                                    "Directory list must start with :ABSOLUTE or :RELATIVE",
                                    dr,
                                ));
                            }
                        };
                        let mut out_items = vec![parts[0]];
                        let mut seen_wi = false;
                        for (i, &seg) in parts[1..].iter().enumerate() {
                            if let Some(sr) = seg.as_symbol_raw() {
                                let k = vm.heap.symbols.name(SymbolId(sr));
                                match k {
                                    "UP" | "BACK" => {
                                        if (is_abs && i == 0) || seen_wi {
                                            return Err(vm.make_error(
                                                "FILE-ERROR",
                                                "Invalid :UP/:BACK in MAKE-PATHNAME :DIRECTORY",
                                                def_pn,
                                            ));
                                        }
                                        out_items.push(vm.heap.symbols.intern(":UP"));
                                    }
                                    "WILD" => {
                                        out_items.push(vm.heap.symbols.intern(":WILD"));
                                    }
                                    "WILD-INFERIORS" => {
                                        seen_wi = true;
                                        out_items.push(vm.heap.symbols.intern(":WILD-INFERIORS"));
                                    }
                                    _ => {
                                        return Err(vm.make_error(
                                            "FILE-ERROR",
                                            "Invalid symbol in MAKE-PATHNAME :DIRECTORY",
                                            def_pn,
                                        ));
                                    }
                                }
                            } else if vm.is_real_str(seg)
                                && let Some(ss) = vm.heap.get_str(seg)
                            {
                                out_items.push(normalize_make_str(vm, &ss, is_logical));
                            } else {
                                return Err(vm.make_error(
                                    "TYPE-ERROR",
                                    "Invalid directory component in MAKE-PATHNAME",
                                    seg,
                                ));
                            }
                        }
                        vm.heap.list(&out_items)
                    }
                } else {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Invalid :DIRECTORY in MAKE-PATHNAME",
                        dr,
                    ));
                };
            }
            if let Some(nv) = name_arg {
                name = if nv.is_nil() {
                    Value::NIL
                } else if nv.as_symbol_raw().is_some()
                    && matches!(vm.designator_str(nv).as_str(), "WILD" | "UNSPECIFIC")
                {
                    nv
                } else if vm.is_real_str(nv)
                    && let Some(s) = vm.heap.get_str(nv)
                {
                    normalize_make_str(vm, &s, is_logical)
                } else {
                    return Err(vm.make_error("TYPE-ERROR", "Invalid :NAME in MAKE-PATHNAME", nv));
                };
            }
            if let Some(tv) = type_arg {
                ty = if tv.is_nil() {
                    Value::NIL
                } else if tv.as_symbol_raw().is_some()
                    && matches!(vm.designator_str(tv).as_str(), "WILD" | "UNSPECIFIC")
                {
                    tv
                } else if vm.is_real_str(tv)
                    && let Some(s) = vm.heap.get_str(tv)
                {
                    normalize_make_str(vm, &s, is_logical)
                } else {
                    return Err(vm.make_error("TYPE-ERROR", "Invalid :TYPE in MAKE-PATHNAME", tv));
                };
            }
            if let Some(vv) = ver_arg {
                ver = if vv.is_nil() {
                    Value::NIL
                } else if vv.as_symbol_raw().is_some()
                    && matches!(
                        vm.designator_str(vv).as_str(),
                        "WILD" | "NEWEST" | "UNSPECIFIC"
                    )
                {
                    vv
                } else if let Some(n) = vm.heap.get_int(vv)
                    && n > 0
                {
                    vv
                } else {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Invalid :VERSION in MAKE-PATHNAME",
                        vv,
                    ));
                };
            }
            Ok(vm.alloc_pathname(is_logical, [host, dev, dir, name, ty, ver]))
        });
        self.def_builtin("MERGE-PATHNAMES", |vm, args| {
            if args.is_empty() || args.len() > 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MERGE-PATHNAMES requires 1 to 3 arguments",
                    Value::NIL,
                ));
            }
            vm.merge_pathnames_val(args[0], args.get(1).copied(), args.get(2).copied())
        });
        self.def_builtin("TRUENAME", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "TRUENAME requires 1 argument", Value::NIL));
            }
            let p = vm.resolve_pathspec_str(args[0])?;
            if p.contains('*') || p.contains('?') {
                return Err(vm.make_error(
                    "FILE-ERROR",
                    "Wildcard pathnames are not allowed in TRUENAME",
                    args[0],
                ));
            }
            let resolved = vm.resolve_default_pathname(std::path::Path::new(&p));
            let canon = std::fs::canonicalize(&resolved).map_err(|e| {
                vm.make_error("FILE-ERROR", &e.to_string(), args[0])
            })?;
            let mut cs = canon.to_string_lossy().into_owned();
            if canon.is_dir() && !cs.ends_with('/') {
                cs.push('/');
            }
            Ok(vm.parse_pathname_str(&cs))
        });
        self.def_builtin("FILE-WRITE-DATE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "FILE-WRITE-DATE requires 1 argument", Value::NIL));
            }
            let p = vm.resolve_pathspec_str(args[0])?;
            if p.contains('*') || p.contains('?') {
                return Err(vm.make_error(
                    "FILE-ERROR",
                    "Wildcard pathnames are not allowed in FILE-WRITE-DATE",
                    args[0],
                ));
            }
            let resolved = vm.resolve_default_pathname(std::path::Path::new(&p));
            let meta = std::fs::metadata(&resolved).map_err(|e| {
                vm.make_error("FILE-ERROR", &e.to_string(), args[0])
            })?;
            let mtime = meta.modified().map_err(|e| {
                vm.make_error("FILE-ERROR", &e.to_string(), args[0])
            })?;
            let unix_secs = mtime
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            // CL universal time epoch is 1900-01-01 (2_208_988_800s before 1970-01-01).
            Ok(Value::from_fixnum((unix_secs + 2_208_988_800) as i64))
        });
        self.def_builtin("DELETE-FILE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "DELETE-FILE requires 1 argument", Value::NIL));
            }
            let p = vm.resolve_pathspec_str(args[0])?;
            if p.contains('*') || p.contains('?') {
                return Err(vm.make_error(
                    "FILE-ERROR",
                    "Wildcard pathnames are not allowed in DELETE-FILE",
                    args[0],
                ));
            }
            let resolved = vm.resolve_default_pathname(std::path::Path::new(&p));
            let rm_res = if resolved.is_dir() {
                std::fs::remove_dir(&resolved)
            } else {
                std::fs::remove_file(&resolved)
            };
            rm_res.map_err(|e| vm.make_error("FILE-ERROR", &e.to_string(), args[0]))?;
            Ok(Value::T)
        });
        self.def_builtin("ENSURE-DIRECTORIES-EXIST", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "ENSURE-DIRECTORIES-EXIST requires at least 1 argument", Value::NIL));
            }
            validate_kwargs(vm, &args[1..], &["VERBOSE"])?;
            let pn = vm.pathname_from_designator(args[0])?;
            let p = vm.resolve_pathspec_str(pn)?;
            if p.contains('*') || p.contains('?') {
                return Err(vm.make_error(
                    "FILE-ERROR",
                    "Wildcard pathnames are not allowed in ENSURE-DIRECTORIES-EXIST",
                    args[0],
                ));
            }
            let resolved = vm.resolve_default_pathname(std::path::Path::new(&p));
            let dir = if p.ends_with('/') {
                Some(resolved.as_path())
            } else {
                resolved.parent()
            };
            let mut created = Value::NIL;
            if let Some(d) = dir
                && !d.as_os_str().is_empty()
                && !d.exists()
            {
                std::fs::create_dir_all(d).map_err(|e| {
                    vm.make_error("FILE-ERROR", &e.to_string(), args[0])
                })?;
                created = Value::T;
            }
            vm.multiple_values = vec![pn, created];
            Ok(pn)
        });
        self.def_builtin("TYPE-OF", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "TYPE-OF requires 1 argument", Value::NIL));
            }
            let v = args[0];
            let name = match v.tag() {
                Tag::Fixnum => {
                    let n = v.as_fixnum().unwrap_or(0);
                    if n == 0 || n == 1 {
                        "BIT"
                    } else if n >= 2 {
                        let int_sym = vm.heap.symbols.intern_cl("INTEGER");
                        return Ok(vm.heap.list(&[
                            int_sym,
                            Value::from_fixnum(0),
                            Value::from_fixnum(n),
                        ]));
                    } else {
                        "FIXNUM"
                    }
                }
                Tag::Char => {
                    let ch = v.as_char().unwrap_or('\0');
                    if ch.is_ascii() && (ch == '\n' || (' '..='~').contains(&ch)) {
                        "STANDARD-CHAR"
                    } else {
                        "BASE-CHAR"
                    }
                }
                Tag::SingleFloat => "SINGLE-FLOAT",
                Tag::ShortStr => "SIMPLE-BASE-STRING",
                Tag::Symbol => {
                    if v.is_nil() {
                        "NULL"
                    } else if v == Value::T {
                        "BOOLEAN"
                    } else if v
                        .as_symbol_raw()
                        .is_some_and(|sr| vm.heap.symbols.is_keyword(SymbolId(sr)))
                    {
                        "KEYWORD"
                    } else {
                        "SYMBOL"
                    }
                }
                Tag::Cons => "CONS",
                Tag::Vector => {
                    if vm.is_readtable_val(v) {
                        "READTABLE"
                    } else if let Some(kind) = vm.stream_compound_kind(v) {
                        match kind {
                            "BROADCAST" => "BROADCAST-STREAM",
                            "CONCATENATED" => "CONCATENATED-STREAM",
                            "TWO-WAY" => "TWO-WAY-STREAM",
                            "ECHO" => "ECHO-STREAM",
                            "SYNONYM" => "SYNONYM-STREAM",
                            _ => "STREAM",
                        }
                    } else if let Some((sub, idx)) = v.as_vector() {
                        if sub == 1 && vm.file_streams.contains_key(&idx) {
                            "FILE-STREAM"
                        } else if sub == 1 && vm.string_stream_modes.contains_key(&idx) {
                            "STRING-STREAM"
                        } else if vm.heap.hash_table_id(v).is_some() {
                            "HASH-TABLE"
                        } else if vm.heap.vector_dimensions(v).is_some_and(|d| d.len() != 1) {
                            if vm.heap.vector_adjustable(v) {
                                "ARRAY"
                            } else {
                                "SIMPLE-ARRAY"
                            }
                        } else {
                            let is_simple = vm.heap.vector_fill_pointer(v).is_none()
                                && !vm.heap.vector_adjustable(v);
                            match &vm.heap.vectors[idx as usize] {
                                SpecializedVector::String(_)
                                | SpecializedVector::StringSlice { .. } => {
                                    if vm.nil_elem_arrays.contains(&idx) {
                                        if is_simple {
                                            "SIMPLE-STRING"
                                        } else {
                                            "STRING"
                                        }
                                    } else if is_simple {
                                        "SIMPLE-BASE-STRING"
                                    } else {
                                        "BASE-STRING"
                                    }
                                }
                                SpecializedVector::General(_)
                                | SpecializedVector::GeneralSlice { .. } => {
                                    if is_simple {
                                        "SIMPLE-VECTOR"
                                    } else {
                                        "VECTOR"
                                    }
                                }
                                SpecializedVector::U8(_) if sub == 5 => {
                                    if is_simple {
                                        "SIMPLE-BIT-VECTOR"
                                    } else {
                                        "BIT-VECTOR"
                                    }
                                }
                                SpecializedVector::F64(vec_f64) => {
                                    let len = vec_f64.len() as i64;
                                    let head = vm.heap.symbols.intern_cl(if is_simple {
                                        "SIMPLE-ARRAY"
                                    } else {
                                        "ARRAY"
                                    });
                                    let et = vm.heap.symbols.intern_cl("DOUBLE-FLOAT");
                                    let dims = vm.heap.list(&[Value::from_fixnum(len)]);
                                    return Ok(vm.heap.list(&[head, et, dims]));
                                }
                                SpecializedVector::I32(vec_i32) => {
                                    let len = vec_i32.len() as i64;
                                    let head = vm.heap.symbols.intern_cl(if is_simple {
                                        "SIMPLE-ARRAY"
                                    } else {
                                        "ARRAY"
                                    });
                                    let et = vm.heap.symbols.intern_cl("SIGNED-BYTE");
                                    let et32 = vm.heap.list(&[et, Value::from_fixnum(32)]);
                                    let dims = vm.heap.list(&[Value::from_fixnum(len)]);
                                    return Ok(vm.heap.list(&[head, et32, dims]));
                                }
                                SpecializedVector::U8(vec_u8) => {
                                    let len = vec_u8.len() as i64;
                                    let head = vm.heap.symbols.intern_cl(if is_simple {
                                        "SIMPLE-ARRAY"
                                    } else {
                                        "ARRAY"
                                    });
                                    let et = vm.heap.symbols.intern_cl("UNSIGNED-BYTE");
                                    let et8 = vm.heap.list(&[et, Value::from_fixnum(8)]);
                                    let dims = vm.heap.list(&[Value::from_fixnum(len)]);
                                    return Ok(vm.heap.list(&[head, et8, dims]));
                                }
                            }
                        }
                    } else {
                        "VECTOR"
                    }
                }
                Tag::Function => {
                    if matches!(v.as_function(), Some((3, _))) {
                        "STANDARD-GENERIC-FUNCTION"
                    } else if matches!(v.as_function(), Some((1 | 2 | 4, _))) {
                        "COMPILED-FUNCTION"
                    } else {
                        "FUNCTION"
                    }
                }
                Tag::Instance => {
                    if let Some((cid, _)) = vm.instance_class_and_idx(v) {
                        let meta = &vm.classes[cid.0 as usize];
                        if meta.name.0 != 0 && vm.class_by_name.get(&meta.name) == Some(&cid) {
                            return Ok(Value::from_symbol_raw(meta.name.0));
                        }
                        return Ok(meta.class_object);
                    }
                    "STANDARD-OBJECT"
                }
                Tag::HeapNumber => {
                    if vm.heap.is_integer(v) {
                        if vm.num_partial_cmp(v, Value::from_fixnum(0))?
                            == Some(std::cmp::Ordering::Greater)
                        {
                            let mpf = vm
                                .cl_special_value("MOST-POSITIVE-FIXNUM")
                                .unwrap_or(Value::from_fixnum((1i64 << 60) - 1));
                            let lo = vm.num_add(mpf, Value::from_fixnum(1))?;
                            let int_sym = vm.heap.symbols.intern_cl("INTEGER");
                            return Ok(vm.heap.list(&[int_sym, lo, v]));
                        }
                        "BIGNUM"
                    } else if vm.heap.is_rational(v) {
                        "RATIO"
                    } else if vm.heap.get_double_f64(v).is_some() {
                        "DOUBLE-FLOAT"
                    } else if vm.heap.get_complex(v).is_some() {
                        "COMPLEX"
                    } else {
                        "NUMBER"
                    }
                }
                Tag::Unbound => "T",
            };
            Ok(vm.heap.symbols.intern_cl(name))
        });
        self.def_builtin("LISP-IMPLEMENTATION-TYPE", |vm, _| {
            Ok(vm.heap.alloc_str("RUCL (Rust Unified Common Lisp)"))
        });
        self.def_builtin("LISP-IMPLEMENTATION-VERSION", |vm, _| {
            Ok(vm.heap.alloc_str("0.1.0-ansi-978"))
        });

        self.def_builtin("SYMBOL-NAME", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SYMBOL-NAME requires 1 argument", Value::NIL));
            }
            let Some(sr) = args[0].as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "SYMBOL-NAME expects SYMBOL", args[0]));
            };
            let name = vm.heap.symbols.name(SymbolId(sr)).to_string();
            Ok(vm.heap.alloc_str(&name))
        });
        self.def_builtin("SYMBOL-VALUE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SYMBOL-VALUE requires 1 argument", Value::NIL));
            }
            let Some(sr) = args[0].as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "SYMBOL-VALUE expects SYMBOL", args[0]));
            };
            let v = vm.heap.symbols.val(SymbolId(sr));
            if v == Value::UNBOUND {
                Err(vm.make_error("UNBOUND-VARIABLE", "Unbound symbol value", args[0]))
            } else {
                Ok(v)
            }
        });
        self.def_builtin("SYMBOL-FUNCTION", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SYMBOL-FUNCTION requires 1 argument", Value::NIL));
            }
            let Some(sr) = args[0].as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "SYMBOL-FUNCTION expects SYMBOL", args[0]));
            };
            let sym = SymbolId(sr);
            let entry = vm.heap.symbols.get(sym);
            let f = entry.function;
            if f == Value::UNBOUND {
                if vm.is_builtin_cl_macro(sym)
                    || (entry.package == vm.heap.symbols.cl_pkg
                        && is_ansi_special_operator_name(&entry.name))
                {
                    Ok(vm.builtin_macro_stub)
                } else {
                    Err(vm.make_error("UNDEFINED-FUNCTION", "Undefined function", args[0]))
                }
            } else {
                Ok(f)
            }
        });
        self.def_builtin("SYMBOL-PLIST", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SYMBOL-PLIST requires 1 argument", Value::NIL));
            }
            let Some(sr) = args[0].as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "SYMBOL-PLIST expects SYMBOL", args[0]));
            };
            Ok(vm.heap.symbols.get(SymbolId(sr)).plist)
        });
        self.def_builtin("BOUNDP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "BOUNDP requires 1 argument", Value::NIL));
            }
            let Some(sr) = args[0].as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "BOUNDP expects SYMBOL", args[0]));
            };
            let bound = vm.heap.symbols.val(SymbolId(sr)) != Value::UNBOUND;
            Ok(if bound { Value::T } else { Value::NIL })
        });
        self.def_builtin("FBOUNDP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "FBOUNDP requires 1 argument", Value::NIL));
            }
            let spec = args[0];
            let Some((is_setf, base_sym)) = vm.parse_fn_specifier(spec) else {
                return Err(vm.make_error("TYPE-ERROR", "Invalid function name", spec));
            };
            let fbound = if is_setf {
                vm.setf_functions.contains_key(&base_sym)
            } else {
                let entry = vm.heap.symbols.get(base_sym);
                entry.function != Value::UNBOUND
                    || vm.is_builtin_cl_macro(base_sym)
                    || (entry.package == vm.heap.symbols.cl_pkg
                        && is_ansi_special_operator_name(&entry.name))
            };
            Ok(if fbound { Value::T } else { Value::NIL })
        });
        self.def_builtin("FMAKUNBOUND", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "FMAKUNBOUND requires 1 argument", Value::NIL));
            }
            let spec = args[0];
            let Some((is_setf, base_sym)) = vm.parse_fn_specifier(spec) else {
                return Err(vm.make_error("TYPE-ERROR", "Invalid function name", spec));
            };
            if is_setf {
                vm.setf_functions.remove(&base_sym);
            } else {
                let entry = vm.heap.symbols.get_mut(base_sym);
                entry.function = Value::UNBOUND;
                entry.is_macro = false;
            }
            Ok(spec)
        });
        self.def_builtin("MAKUNBOUND", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "MAKUNBOUND requires 1 argument", Value::NIL));
            }
            let Some(sr) = args[0].as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "MAKUNBOUND expects SYMBOL", args[0]));
            };
            vm.heap.symbols.set_val(SymbolId(sr), Value::UNBOUND);
            Ok(args[0])
        });
        self.def_builtin("SET", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "SET requires 2 arguments", Value::NIL));
            }
            let Some(sr) = args[0].as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "SET expects SYMBOL", args[0]));
            };
            vm.heap.symbols.set_val(SymbolId(sr), args[1]);
            Ok(args[1])
        });
        self.def_builtin("COPY-SYMBOL", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "COPY-SYMBOL requires 1 or 2 arguments", Value::NIL));
            }
            let Some(sr) = args[0].as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "COPY-SYMBOL expects SYMBOL", args[0]));
            };
            let copy_props = args.get(1).is_some_and(|v| !v.is_nil());
            let src = vm.heap.symbols.get(SymbolId(sr)).clone();
            let new_id = vm.heap.symbols.make_symbol(&src.name);
            if copy_props {
                let cloned_plist = if src.plist.is_cons() {
                    if let Ok(elems) = vm.heap.list_to_vec(src.plist) {
                        vm.heap.list(&elems)
                    } else {
                        src.plist
                    }
                } else {
                    src.plist
                };
                let src_val = vm.heap.symbols.val(SymbolId(sr));
                vm.heap.symbols.set_val(new_id, src_val);
                let dst = vm.heap.symbols.get_mut(new_id);
                dst.function = src.function;
                dst.is_macro = src.is_macro;
                dst.plist = cloned_plist;
            }
            Ok(Value::from_symbol_raw(new_id.0))
        });
        self.def_builtin("REMPROP", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "REMPROP requires 2 arguments", Value::NIL));
            }
            let Some(sr) = args[0].as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "REMPROP expects SYMBOL", args[0]));
            };
            let sym = SymbolId(sr);
            let indicator = args[1];
            let plist = vm.heap.symbols.get(sym).plist;
            let items = vm.heap.list_to_vec(plist).unwrap_or_default();
            let mut out = Vec::with_capacity(items.len());
            let mut found = false;
            for pair in items.chunks(2) {
                if pair.len() == 2 && !found && pair[0] == indicator {
                    found = true;
                } else {
                    out.extend_from_slice(pair);
                }
            }
            if found {
                let new_plist = vm.heap.list(&out);
                vm.heap.symbols.get_mut(sym).plist = new_plist;
                Ok(Value::T)
            } else {
                Ok(Value::NIL)
            }
        });
        self.def_builtin("GENTEMP", |vm, args| {
            if args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "GENTEMP takes at most 2 arguments",
                    Value::NIL,
                ));
            }
            let prefix = if let Some(&p) = args.first() {
                vm.is_real_str(p)
                    .then(|| vm.heap.get_str(p))
                    .flatten()
                    .ok_or_else(|| {
                        let exp = vm.heap.symbols.intern_cl("STRING");
                        vm.make_type_error_with_expected(p, exp, "GENTEMP prefix must be a STRING")
                    })?
            } else {
                "T".to_string()
            };
            let pkg = if let Some(&pk) = args.get(1) {
                let is_pkg = pk
                    .as_instance()
                    .is_some_and(|(cid, _)| cid == vm.package_class_id);
                let is_str_desig =
                    vm.is_real_str(pk) || pk.as_symbol_raw().is_some() || pk.as_char().is_some();
                if !is_pkg && !is_str_desig {
                    let exp = vm.heap.symbols.intern_cl("PACKAGE");
                    return Err(vm.make_type_error_with_expected(
                        pk,
                        exp,
                        "GENTEMP package must be a PACKAGE or string designator",
                    ));
                }
                vm.resolve_package_id(pk).ok_or_else(|| {
                    vm.make_error("PACKAGE-ERROR", "Unknown package in GENTEMP", pk)
                })?
            } else {
                vm.current_package_id()
            };
            let mut n = 1usize;
            loop {
                let cand = format!("{prefix}{n}");
                if vm.heap.symbols.find_symbol_with_status(pkg, &cand).is_none() {
                    let id = vm.heap.symbols.intern_in(pkg, &cand);
                    return Ok(Value::from_symbol_raw(id.0));
                }
                n += 1;
            }
        });
        self.def_builtin("SPECIAL-OPERATOR-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SPECIAL-OPERATOR-P requires 1 argument", Value::NIL));
            }
            let Some(sr) = args[0].as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "SPECIAL-OPERATOR-P expects SYMBOL", args[0]));
            };
            let name = vm.heap.symbols.name(SymbolId(sr));
            let is_special = is_ansi_special_operator_name(name);
            Ok(if is_special { Value::T } else { Value::NIL })
        });
        self.def_builtin("GENSYM", |vm, args| {
            if args.len() > 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "GENSYM accepts at most 1 argument",
                    Value::NIL,
                ));
            }
            match args.first().copied() {
                Some(v) => {
                    if let Some(n) = vm.heap.get_bigint(v) {
                        if n.is_negative() {
                            return Err(vm.make_error(
                                "TYPE-ERROR",
                                "GENSYM integer suffix must be non-negative",
                                v,
                            ));
                        }
                        let id = vm.heap.symbols.make_symbol(&format!("G{n}"));
                        return Ok(Value::from_symbol_raw(id.0));
                    }
                    if vm.is_real_str(v)
                        && let Some(prefix) = vm.heap.get_str(v)
                    {
                        return vm.gensym_val_checked(&prefix);
                    }
                    Err(vm.make_error(
                        "TYPE-ERROR",
                        "GENSYM expects a string or non-negative integer",
                        v,
                    ))
                }
                None => vm.gensym_val_checked("G"),
            }
        });
        self.def_builtin("MAKE-SYMBOL", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-SYMBOL requires 1 argument",
                    Value::NIL,
                ));
            }
            let s_val = args[0];
            let name = if vm.is_real_str(s_val) {
                vm.heap.get_str(s_val)
            } else {
                None
            }
            .ok_or_else(|| vm.make_error("TYPE-ERROR", "MAKE-SYMBOL expects STRING", s_val))?;
            let id = vm.heap.symbols.make_symbol(&name);
            Ok(Value::from_symbol_raw(id.0))
        });
        self.def_builtin("MACRO-FUNCTION", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MACRO-FUNCTION requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let sym_val = args[0];
            let Some(sym_raw) = sym_val.as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "MACRO-FUNCTION expects SYMBOL", sym_val));
            };
            let sym = SymbolId(sym_raw);
            let local_mac = if args.len() == 2 {
                vm.lexical_env_from_value(args[1]).lookup_local_macro(sym)
            } else {
                None
            };
            let entry = vm.heap.symbols.get(sym);
            let mac_fn_opt = if let Some(lm) = local_mac {
                Some(lm)
            } else if entry.is_macro && entry.function != Value::UNBOUND {
                Some(entry.function)
            } else {
                None
            };
            if let Some(fn_val) = mac_fn_opt {
                let needs_wrap = match fn_val.as_function() {
                    Some((0, _)) => true,
                    Some((4, idx)) => !matches!(
                        vm.native_closures[idx as usize],
                        crate::NativeClosure::MacroExpander { .. }
                    ),
                    _ => false,
                };
                if needs_wrap {
                    Ok(vm.alloc_native_closure(crate::NativeClosure::MacroExpander {
                        inner: fn_val,
                    }))
                } else {
                    Ok(fn_val)
                }
            } else if vm.is_builtin_cl_macro(sym) {
                Ok(vm.builtin_macro_stub)
            } else {
                Ok(Value::NIL)
            }
        });
        self.def_builtin("COMPILER-MACRO-FUNCTION", |vm, args| {
            let spec = args.first().copied().unwrap_or(Value::NIL);
            let Some(key) = vm.parse_fn_specifier(spec) else {
                return Err(vm.make_error("TYPE-ERROR", "Invalid function name", spec));
            };
            Ok(vm.compiler_macros.get(&key).copied().unwrap_or(Value::NIL))
        });
        self.def_builtin("MACROEXPAND-1", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MACROEXPAND-1 requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let form = args[0];
            let mut env = vm.lexical_env_from_value(args.get(1).copied().unwrap_or(Value::NIL));
            let (expanded, did) = vm.macroexpand_1_step(form, &mut env)?;
            vm.multiple_values = vec![expanded, if did { Value::T } else { Value::NIL }];
            Ok(expanded)
        });
        self.def_builtin("MACROEXPAND", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MACROEXPAND requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let mut cur = args[0];
            let mut env = vm.lexical_env_from_value(args.get(1).copied().unwrap_or(Value::NIL));
            let mut ever = false;
            loop {
                let (next, did) = vm.macroexpand_1_step(cur, &mut env)?;
                if !did {
                    vm.multiple_values = vec![next, if ever { Value::T } else { Value::NIL }];
                    return Ok(next);
                }
                ever = true;
                cur = next;
            }
        });
        self.def_builtin("GET-SETF-EXPANSION", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "GET-SETF-EXPANSION requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let place = args[0];
            let mut env = vm.lexical_env_from_value(args.get(1).copied().unwrap_or(Value::NIL));
            let (dummies, vals, store_vars, writer, reader) =
                vm.get_setf_expansion_parts(place, &mut env)?;
            let d_list = vm.heap.list(&dummies);
            let v_list = vm.heap.list(&vals);
            let s_list = vm.heap.list(&store_vars);
            vm.multiple_values = vec![d_list, v_list, s_list, writer, reader];
            Ok(d_list)
        });
        let documentation_fn: crate::BuiltinFn = |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "DOCUMENTATION requires 2 arguments",
                    Value::NIL,
                ));
            }
            let obj = args[0];
            let doc_ty = args[1];
            Ok(match vm.get_documentation(obj, doc_ty) {
                Some(s) => vm.heap.alloc_str(&s),
                None => Value::NIL,
            })
        };
        self.def_builtin_in_pkg("RUCL", "%DOCUMENTATION", documentation_fn);
        self.def_builtin_in_pkg("RUCL", "%SET-DOCUMENTATION", |vm, args| {
            if args.len() != 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "(SETF DOCUMENTATION) requires 3 arguments",
                    Value::NIL,
                ));
            }
            let new_val = args[0];
            let obj = args[1];
            let doc_ty = args[2];
            let doc_opt = if new_val.is_nil() {
                None
            } else if let Some(s) = vm.heap.get_str(new_val) {
                Some(s)
            } else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "(SETF DOCUMENTATION) value must be a STRING or NIL",
                    new_val,
                ));
            };
            vm.set_documentation(obj, doc_ty, doc_opt);
            Ok(new_val)
        });
        self.def_builtin_in_pkg("RUCL", "%FORMAT-TO-STREAM", |vm, args| {
            if args.len() != 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "%FORMAT-TO-STREAM requires stream, control, and arg-list",
                    Value::NIL,
                ));
            }
            let stream_val = args[0];
            let ctrl_val = args[1];
            let arg_list = args[2];
            let items = vm
                .heap
                .list_to_vec(arg_list)
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, arg_list))?;
            let Some(fmt_str) = vm.heap.get_str(ctrl_val) else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "FORMATTER control must be a STRING",
                    ctrl_val,
                ));
            };
            let (out, consumed, _) = vm.format_control(&fmt_str, &items)?;
            let target = if stream_val == Value::T {
                None
            } else {
                Some(stream_val)
            };
            vm.write_str_to_stream(target, &out);
            let mut cur = arg_list;
            for _ in 0..consumed {
                if let Some(cid) = cur.as_cons() {
                    cur = vm.heap.conses.cdr(cid);
                } else {
                    cur = Value::NIL;
                    break;
                }
            }
            Ok(cur)
        });

        // Printer & Pretty-Printer Builtins
        self.def_builtin("WRITE", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "WRITE requires an object and keyword pairs",
                    Value::NIL,
                ));
            }
            let obj = args[0];
            let kw = vm.parse_write_kwargs(&args[1..])?;
            let s = vm.format_with_print_vars_checked_mut(
                obj,
                kw.escape,
                kw.readably,
                kw.base,
                kw.radix,
                kw.case.as_deref(),
                kw.gensym,
                kw.level,
                kw.length,
                kw.circle,
                kw.array,
            )?;
            vm.write_str_to_stream(kw.stream, &s);
            Ok(obj)
        });
        self.def_builtin("PPRINT", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PPRINT requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let s = vm.format_with_print_vars_checked_mut(
                args[0],
                Some(true),
                None,
                None,
                None,
                None,
                None,
                crate::PrintLimitOverride::Inherit,
                crate::PrintLimitOverride::Inherit,
                None,
                None,
            )?;
            let s = format!("\n{s}");
            vm.write_str_to_stream(args.get(1).copied(), &s);
            vm.multiple_values.clear();
            vm.multiple_values_zero = true;
            Ok(Value::NIL)
        });
        self.def_builtin("%PPRINT-BEGIN-BLOCK", |vm, args| {
            let strm = args.first().copied().unwrap_or(Value::NIL);
            let pfx_val = args.get(1).copied().unwrap_or(Value::NIL);
            let ppfx_val = args.get(2).copied().unwrap_or(Value::NIL);
            let sfx_val = args.get(3).copied().unwrap_or(Value::NIL);
            if !pfx_val.is_nil() && !ppfx_val.is_nil() {
                return Err(vm.make_error(
                    "ERROR",
                    "Cannot specify both :PREFIX and :PER-LINE-PREFIX in PPRINT-LOGICAL-BLOCK",
                    Value::NIL,
                ));
            }
            let check_str = |v: Value, label: &str| -> Result<String, crate::ControlSignal> {
                if v.is_nil() {
                    Ok(String::new())
                } else {
                    vm.heap.get_str(v).ok_or_else(|| {
                        vm.make_error("TYPE-ERROR", &format!("{label} must be a STRING"), v)
                    })
                }
            };
            let prefix = check_str(pfx_val, ":PREFIX")?;
            let per_line_prefix = check_str(ppfx_val, ":PER-LINE-PREFIX")?;
            let suffix = check_str(sfx_val, ":SUFFIX")?;
            let obj = args.get(4).copied().unwrap_or(Value::NIL);
            let target = vm.resolve_out_stream_target(Some(strm));
            let readably = vm
                .cl_special_value("*PRINT-READABLY*")
                .is_some_and(|v| !v.is_nil());
            let level_zero = !readably
                && vm
                    .cl_special_value("*PRINT-LEVEL*")
                    .and_then(Value::as_fixnum)
                    .is_some_and(|n| n <= 0);
            if level_zero {
                vm.write_str_to_stream(Some(target), "#");
                return Ok(vm.heap.symbols.intern(":SKIP"));
            }
            let circle = vm
                .cl_special_value("*PRINT-CIRCLE*")
                .is_some_and(|v| !v.is_nil());
            if circle && (obj.is_nil() || obj.as_cons().is_some()) {
                let gensym = vm
                    .cl_special_value("*PRINT-GENSYM*")
                    .is_none_or(|v| !v.is_nil());
                let top_len = if readably {
                    None
                } else {
                    vm.cl_special_value("*PRINT-LENGTH*")
                        .and_then(Value::as_fixnum)
                        .filter(|&n| n >= 0)
                        .map(|n| n as usize)
                };
                let mut pc = vm.pprint_circle.take().unwrap_or_else(|| {
                    let mut counts = std::collections::HashMap::new();
                    vm.collect_circle_counts_with_length(obj, gensym, &mut counts, top_len);
                    crate::pprint::PprintCircleState {
                        shared_counts: counts,
                        assigned_labels: std::collections::HashMap::new(),
                        next_label: 0,
                        depth: 0,
                    }
                });
                pc.depth += 1;
                if obj.as_cons().is_some() {
                    if let Some(&lbl) = pc.assigned_labels.get(&obj.0) {
                        vm.write_str_to_stream(Some(target), &format!("#{lbl}#"));
                        pc.depth = pc.depth.saturating_sub(1);
                        if pc.depth > 0 {
                            vm.pprint_circle = Some(pc);
                        }
                        return Ok(vm.heap.symbols.intern(":SKIP"));
                    }
                    if pc.shared_counts.get(&obj.0).copied().unwrap_or(0) > 1 {
                        pc.next_label += 1;
                        let lbl = pc.next_label;
                        pc.assigned_labels.insert(obj.0, lbl);
                        vm.write_str_to_stream(Some(target), &format!("#{lbl}="));
                    }
                }
                vm.pprint_circle = Some(pc);
            }
            let pp = vm
                .cl_special_value("*PRINT-PRETTY*")
                .is_some_and(|v| !v.is_nil());
            if pp {
                vm.pprint_stack.push(crate::pprint::PprintBlockFrame {
                    target_stream: target.0,
                    block: crate::pprint::PprintBlock {
                        prefix,
                        per_line_prefix,
                        suffix,
                        ops: Vec::new(),
                    },
                });
                Ok(Value::T)
            } else {
                if !prefix.is_empty() {
                    vm.write_str_to_stream(Some(target), &prefix);
                } else if !per_line_prefix.is_empty() {
                    vm.write_str_to_stream(Some(target), &per_line_prefix);
                }
                Ok(Value::NIL)
            }
        });
        self.def_builtin("%PPRINT-CDR-SHARED-P", |vm, args| {
            let cur = args.first().copied().unwrap_or(Value::NIL);
            let shared = cur.as_cons().is_some()
                && vm.pprint_circle.as_ref().is_some_and(|pc| {
                    pc.assigned_labels.contains_key(&cur.0)
                        || pc.shared_counts.get(&cur.0).copied().unwrap_or(0) > 1
                });
            Ok(if shared { Value::T } else { Value::NIL })
        });
        self.def_builtin("%PPRINT-END-BLOCK", |vm, args| {
            let was_pretty = args.first().is_some_and(|v| !v.is_nil());
            let strm = args.get(1).copied().unwrap_or(Value::NIL);
            let sfx_val = args.get(2).copied().unwrap_or(Value::NIL);
            if was_pretty {
                if let Some(frame) = vm.pprint_stack.pop() {
                    if let Some(parent) = vm.pprint_stack.last_mut()
                        && parent.target_stream == frame.target_stream
                    {
                        parent
                            .block
                            .ops
                            .push(crate::pprint::PprintOp::Block(Box::new(frame.block)));
                    } else {
                        let (right_margin, miser_width, print_lines) =
                            vm.pprint_layout_params();
                        let start_col = vm.stream_current_col(Value(frame.target_stream));
                        let rendered = crate::pprint::render_block(
                            &frame.block,
                            start_col,
                            right_margin,
                            miser_width,
                            print_lines,
                        );
                        vm.write_str_to_stream(Some(Value(frame.target_stream)), &rendered);
                    }
                }
            } else if !sfx_val.is_nil()
                && let Some(sfx) = vm.heap.get_str(sfx_val)
            {
                vm.write_str_to_stream(Some(strm), &sfx);
            }
            if let Some(mut pc) = vm.pprint_circle.take() {
                pc.depth = pc.depth.saturating_sub(1);
                if pc.depth > 0 {
                    vm.pprint_circle = Some(pc);
                }
            }
            Ok(Value::NIL)
        });
        fn pprint_seq_impl(
            vm: &mut crate::Vm,
            args: &[Value],
            nl_kind: crate::pprint::NewlineKind,
            tabsize: Option<usize>,
            fn_name: &str,
        ) -> Result<Value, crate::ControlSignal> {
            let max_args = if tabsize.is_some() { 5 } else { 4 };
            if args.len() < 2 || args.len() > max_args {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    &format!("{fn_name} requires 2 to {max_args} arguments"),
                    Value::NIL,
                ));
            }
            let strm = args[0];
            let obj = args[1];
            let colon_p = args.get(2).is_none_or(|v| !v.is_nil());
            let tab_sz = if tabsize.is_some() {
                let ts = args
                    .get(4)
                    .and_then(|v| v.as_fixnum())
                    .unwrap_or(16)
                    .max(1) as usize;
                Some(ts)
            } else {
                None
            };
            if !obj.is_list() {
                let s = vm.format_with_print_vars_checked_mut(
                    obj,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    crate::PrintLimitOverride::Inherit,
                    crate::PrintLimitOverride::Inherit,
                    None,
                    None,
                )?;
                vm.write_str_to_stream(Some(strm), &s);
                return Ok(Value::NIL);
            }
            let target = vm.resolve_out_stream_target(Some(strm));
            let print_len = vm
                .cl_special_value("*PRINT-LENGTH*")
                .and_then(Value::as_fixnum)
                .filter(|&n| n >= 0)
                .map(|n| n as usize);
            let readably = vm
                .cl_special_value("*PRINT-READABLY*")
                .is_some_and(|v| !v.is_nil());
            let level_zero = !readably
                && vm
                    .cl_special_value("*PRINT-LEVEL*")
                    .and_then(Value::as_fixnum)
                    .is_some_and(|n| n <= 0);
            if level_zero {
                vm.write_str_to_stream(Some(target), "#");
                return Ok(Value::NIL);
            }
            let circle = vm
                .cl_special_value("*PRINT-CIRCLE*")
                .is_some_and(|v| !v.is_nil());
            let mut entered_circle = false;
            if circle {
                let gensym = vm
                    .cl_special_value("*PRINT-GENSYM*")
                    .is_none_or(|v| !v.is_nil());
                let mut pc = vm.pprint_circle.take().unwrap_or_else(|| {
                    let mut counts = std::collections::HashMap::new();
                    vm.collect_circle_counts_with_length(
                        obj,
                        gensym,
                        &mut counts,
                        if readably { None } else { print_len },
                    );
                    crate::pprint::PprintCircleState {
                        shared_counts: counts,
                        assigned_labels: std::collections::HashMap::new(),
                        next_label: 0,
                        depth: 0,
                    }
                });
                pc.depth += 1;
                entered_circle = true;
                if obj.as_cons().is_some() {
                    if let Some(&lbl) = pc.assigned_labels.get(&obj.0) {
                        vm.write_str_to_stream(Some(target), &format!("#{lbl}#"));
                        pc.depth = pc.depth.saturating_sub(1);
                        if pc.depth > 0 {
                            vm.pprint_circle = Some(pc);
                        }
                        return Ok(Value::NIL);
                    }
                    if pc.shared_counts.get(&obj.0).copied().unwrap_or(0) > 1 {
                        pc.next_label += 1;
                        let lbl = pc.next_label;
                        pc.assigned_labels.insert(obj.0, lbl);
                        vm.write_str_to_stream(Some(target), &format!("#{lbl}="));
                    }
                }
                vm.pprint_circle = Some(pc);
            }
            let pp = vm
                .cl_special_value("*PRINT-PRETTY*")
                .is_some_and(|v| !v.is_nil());
            let (prefix, suffix) = if colon_p { ("(", ")") } else { ("", "") };
            if pp {
                vm.pprint_stack.push(crate::pprint::PprintBlockFrame {
                    target_stream: target.0,
                    block: crate::pprint::PprintBlock {
                        prefix: prefix.to_string(),
                        per_line_prefix: String::new(),
                        suffix: suffix.to_string(),
                        ops: Vec::new(),
                    },
                });
            } else if !prefix.is_empty() {
                vm.write_str_to_stream(Some(target), prefix);
            }
            let mut cur = obj;
            let mut idx = 0usize;
            while let Some(cid) = cur.as_cons() {
                if !readably && print_len.is_some_and(|lim| idx >= lim) {
                    if idx > 0 {
                        vm.write_str_to_stream(Some(target), " ");
                        if pp
                            && let Some(frame) = vm.pprint_stack.last_mut()
                        {
                            frame.block.ops.push(crate::pprint::PprintOp::Newline(nl_kind));
                        }
                    }
                    vm.write_str_to_stream(Some(target), "...");
                    cur = Value::NIL;
                    break;
                }
                if idx > 0
                    && vm.pprint_circle.as_ref().is_some_and(|pc| {
                        pc.assigned_labels.contains_key(&cur.0)
                            || pc.shared_counts.get(&cur.0).copied().unwrap_or(0) > 1
                    })
                {
                    break;
                }
                if idx > 0 {
                    vm.write_str_to_stream(Some(target), " ");
                    if pp
                        && let Some(frame) = vm.pprint_stack.last_mut()
                    {
                        frame.block.ops.push(crate::pprint::PprintOp::Newline(nl_kind));
                        if let Some(ts) = tab_sz {
                            frame.block.ops.push(crate::pprint::PprintOp::Tab(
                                crate::pprint::TabKind::SectionRelative,
                                0,
                                ts,
                            ));
                        }
                    }
                }
                let item = vm.heap.conses.car(cid);
                let s = vm.format_with_print_vars_checked_mut(
                    item,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    crate::PrintLimitOverride::Inherit,
                    crate::PrintLimitOverride::Inherit,
                    None,
                    None,
                )?;
                vm.write_str_to_stream(Some(target), &s);
                cur = vm.heap.conses.cdr(cid);
                idx += 1;
            }
            if !cur.is_nil() {
                if idx > 0 {
                    vm.write_str_to_stream(Some(target), " . ");
                }
                let s = vm.format_with_print_vars_checked_mut(
                    cur,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    crate::PrintLimitOverride::Inherit,
                    crate::PrintLimitOverride::Inherit,
                    None,
                    None,
                )?;
                vm.write_str_to_stream(Some(target), &s);
            }
            if pp {
                if let Some(frame) = vm.pprint_stack.pop() {
                    if let Some(parent) = vm.pprint_stack.last_mut()
                        && parent.target_stream == frame.target_stream
                    {
                        parent
                            .block
                            .ops
                            .push(crate::pprint::PprintOp::Block(Box::new(frame.block)));
                    } else {
                        let (right_margin, miser_width, print_lines) =
                            vm.pprint_layout_params();
                        let start_col = vm.stream_current_col(Value(frame.target_stream));
                        let rendered = crate::pprint::render_block(
                            &frame.block,
                            start_col,
                            right_margin,
                            miser_width,
                            print_lines,
                        );
                        vm.write_str_to_stream(Some(Value(frame.target_stream)), &rendered);
                    }
                }
            } else if !suffix.is_empty() {
                vm.write_str_to_stream(Some(target), suffix);
            }
            if entered_circle && let Some(mut pc) = vm.pprint_circle.take() {
                pc.depth = pc.depth.saturating_sub(1);
                if pc.depth > 0 {
                    vm.pprint_circle = Some(pc);
                }
            }
            Ok(Value::NIL)
        }
        self.def_builtin("PPRINT-LINEAR", |vm, args| {
            pprint_seq_impl(vm, args, crate::pprint::NewlineKind::Linear, None, "PPRINT-LINEAR")
        });
        self.def_builtin("PPRINT-FILL", |vm, args| {
            pprint_seq_impl(vm, args, crate::pprint::NewlineKind::Fill, None, "PPRINT-FILL")
        });
        self.def_builtin("PPRINT-TABULAR", |vm, args| {
            pprint_seq_impl(
                vm,
                args,
                crate::pprint::NewlineKind::Fill,
                Some(16),
                "PPRINT-TABULAR",
            )
        });
        self.def_builtin("PPRINT-NEWLINE", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PPRINT-NEWLINE requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let kind_str = args[0]
                .as_symbol_raw()
                .filter(|&sr| vm.heap.symbols.is_keyword(SymbolId(sr)))
                .map(|sr| vm.heap.symbols.name(SymbolId(sr)));
            let kind = match kind_str {
                Some("LINEAR") => crate::pprint::NewlineKind::Linear,
                Some("FILL") => crate::pprint::NewlineKind::Fill,
                Some("MISER") => crate::pprint::NewlineKind::Miser,
                Some("MANDATORY") => crate::pprint::NewlineKind::Mandatory,
                _ => {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "PPRINT-NEWLINE kind must be :LINEAR, :FILL, :MISER, or :MANDATORY",
                        args[0],
                    ));
                }
            };
            let pp = vm
                .cl_special_value("*PRINT-PRETTY*")
                .is_some_and(|v| !v.is_nil());
            if pp {
                let target = vm.resolve_out_stream_target(args.get(1).copied());
                if let Some(frame) = vm.pprint_stack.last_mut()
                    && frame.target_stream == target.0
                {
                    frame.block.ops.push(crate::pprint::PprintOp::Newline(kind));
                }
            }
            Ok(Value::NIL)
        });
        self.def_builtin("PPRINT-INDENT", |vm, args| {
            if args.len() < 2 || args.len() > 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PPRINT-INDENT requires 2 or 3 arguments",
                    Value::NIL,
                ));
            }
            let rel_str = args[0]
                .as_symbol_raw()
                .filter(|&sr| vm.heap.symbols.is_keyword(SymbolId(sr)))
                .map(|sr| vm.heap.symbols.name(SymbolId(sr)));
            let rel = match rel_str {
                Some("BLOCK") => crate::pprint::IndentRel::Block,
                Some("CURRENT") => crate::pprint::IndentRel::Current,
                _ => {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "PPRINT-INDENT relative-to must be :BLOCK or :CURRENT",
                        args[0],
                    ));
                }
            };
            let n = vm.num_to_f64(args[1])?.trunc() as isize;
            let pp = vm
                .cl_special_value("*PRINT-PRETTY*")
                .is_some_and(|v| !v.is_nil());
            if pp {
                let target = vm.resolve_out_stream_target(args.get(2).copied());
                if let Some(frame) = vm.pprint_stack.last_mut()
                    && frame.target_stream == target.0
                {
                    frame.block.ops.push(crate::pprint::PprintOp::Indent(rel, n));
                }
            }
            Ok(Value::NIL)
        });
        self.def_builtin("PPRINT-TAB", |vm, args| {
            if args.len() < 3 || args.len() > 4 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PPRINT-TAB requires 3 or 4 arguments",
                    Value::NIL,
                ));
            }
            let kind_str = args[0]
                .as_symbol_raw()
                .filter(|&sr| vm.heap.symbols.is_keyword(SymbolId(sr)))
                .map(|sr| vm.heap.symbols.name(SymbolId(sr)));
            let kind = match kind_str {
                Some("LINE") => crate::pprint::TabKind::Line,
                Some("SECTION") => crate::pprint::TabKind::Section,
                Some("LINE-RELATIVE") => crate::pprint::TabKind::LineRelative,
                Some("SECTION-RELATIVE") => crate::pprint::TabKind::SectionRelative,
                _ => {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Invalid PPRINT-TAB kind",
                        args[0],
                    ));
                }
            };
            let Some(colnum) = args[1].as_fixnum().filter(|&n| n >= 0) else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "PPRINT-TAB colnum must be a non-negative integer",
                    args[1],
                ));
            };
            let Some(colinc) = args[2].as_fixnum().filter(|&n| n >= 0) else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "PPRINT-TAB colinc must be a non-negative integer",
                    args[2],
                ));
            };
            let pp = vm
                .cl_special_value("*PRINT-PRETTY*")
                .is_some_and(|v| !v.is_nil());
            if pp {
                let target = vm.resolve_out_stream_target(args.get(3).copied());
                if let Some(frame) = vm.pprint_stack.last_mut()
                    && frame.target_stream == target.0
                {
                    frame.block.ops.push(crate::pprint::PprintOp::Tab(
                        kind,
                        colnum as usize,
                        colinc as usize,
                    ));
                }
            }
            Ok(Value::NIL)
        });
        let ppd_tag = self.heap.symbols.intern(":RUCL-PPRINT-DISPATCH");
        let default_ppd = self.heap.alloc_vector(vec![ppd_tag, Value::NIL]);
        let ppd_sym_val = self.heap.symbols.intern_cl("*PRINT-PPRINT-DISPATCH*");
        let ppd_sym = SymbolId(ppd_sym_val.as_symbol_raw().unwrap());
        self.heap.symbols.get_mut(ppd_sym).is_special = true;
        self.heap.symbols.set_val(ppd_sym, default_ppd);
        self.def_builtin("COPY-PPRINT-DISPATCH", |vm, args| {
            if args.len() > 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "COPY-PPRINT-DISPATCH takes 0 or 1 arguments",
                    Value::NIL,
                ));
            }
            let ppd_tag = vm.heap.symbols.intern(":RUCL-PPRINT-DISPATCH");
            let elems = match args.first().copied() {
                Some(v) if v.is_nil() => vec![ppd_tag, Value::NIL],
                Some(v) => {
                    if !vm.is_pprint_dispatch_val(v) {
                        return Err(vm.make_error(
                            "TYPE-ERROR",
                            "Expected a PPRINT-DISPATCH-TABLE",
                            v,
                        ));
                    }
                    let (_, idx) = v.as_vector().unwrap();
                    if let SpecializedVector::General(items) = &vm.heap.vectors[idx as usize] {
                        items.clone()
                    } else {
                        vec![ppd_tag, Value::NIL]
                    }
                }
                None => {
                    let cur = vm
                        .cl_special_value("*PRINT-PPRINT-DISPATCH*")
                        .unwrap_or(Value::NIL);
                    if let Some((0, idx)) = cur.as_vector()
                        && let SpecializedVector::General(items) = &vm.heap.vectors[idx as usize]
                    {
                        items.clone()
                    } else {
                        vec![ppd_tag, Value::NIL]
                    }
                }
            };
            Ok(vm.heap.alloc_vector(elems))
        });
        self.def_builtin("PPRINT-DISPATCH", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PPRINT-DISPATCH requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let (fn_val, found) = vm.resolve_pprint_dispatch(args[0], args.get(1).copied())?;
            let found_val = if found { Value::T } else { Value::NIL };
            vm.multiple_values = vec![fn_val, found_val];
            Ok(fn_val)
        });
        self.def_builtin("SET-PPRINT-DISPATCH", |vm, args| {
            if args.len() < 2 || args.len() > 4 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SET-PPRINT-DISPATCH requires 2 to 4 arguments",
                    Value::NIL,
                ));
            }
            let type_spec = args[0];
            let fn_arg = args[1];
            let prio_val = args.get(2).copied().unwrap_or_else(|| Value::from_fixnum(0));
            let _ = vm.num_to_f64(prio_val)?;
            let table = match args.get(3).copied() {
                Some(v) => {
                    if !vm.is_pprint_dispatch_val(v) {
                        return Err(vm.make_error(
                            "TYPE-ERROR",
                            "Expected a PPRINT-DISPATCH-TABLE",
                            v,
                        ));
                    }
                    v
                }
                None => vm
                    .cl_special_value("*PRINT-PPRINT-DISPATCH*")
                    .unwrap_or(Value::NIL),
            };
            if !vm.is_pprint_dispatch_val(table) {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "Expected a PPRINT-DISPATCH-TABLE",
                    table,
                ));
            }
            let fn_val = if fn_arg.is_nil() {
                Value::NIL
            } else {
                vm.resolve_callable(fn_arg)?
            };
            let (_, idx) = table.as_vector().unwrap();
            let old_list = match &vm.heap.vectors[idx as usize] {
                SpecializedVector::General(items) => items.get(1).copied().unwrap_or(Value::NIL),
                _ => Value::NIL,
            };
            let old_entries = vm.heap.list_to_vec(old_list).unwrap_or_default();
            let mut filtered = Vec::with_capacity(old_entries.len() + 1);
            if !fn_val.is_nil() {
                let inner = vm.heap.cons(prio_val, fn_val);
                let new_entry = vm.heap.cons(type_spec, inner);
                filtered.push(new_entry);
            }
            for entry in old_entries {
                if let Some(c1) = entry.as_cons() {
                    let existing_ts = vm.heap.conses.car(c1);
                    if !vm.values_equal(existing_ts, type_spec) {
                        filtered.push(entry);
                    }
                }
            }
            let new_list = vm.heap.list(&filtered);
            if let SpecializedVector::General(items) = &mut vm.heap.vectors[idx as usize] {
                if items.len() < 2 {
                    items.resize(2, Value::NIL);
                }
                items[1] = new_list;
            }
            Ok(Value::NIL)
        });

        // Stream, File & Reader Builtins
        self.def_builtin("CLOSE", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "CLOSE requires stream and keyword pairs",
                    Value::NIL,
                ));
            }
            let s = args[0];
            if !vm.is_stream_value(s) {
                return Err(vm.make_error("TYPE-ERROR", "Expected a STREAM", s));
            }
            if let Some((1, idx)) = s.as_vector() {
                let prev = vm.string_stream_modes.insert(idx, 3);
                if prev != Some(3) {
                    vm.flush_file_stream(idx);
                }
                return Ok(if prev == Some(3) { Value::NIL } else { Value::T });
            }
            if s.as_instance().is_some()
                && let Some(was_open) = vm.fd_stream_close(s)
            {
                return Ok(if was_open { Value::T } else { Value::NIL });
            }
            let was_open = vm.closed_streams.insert(s.0);
            Ok(if was_open { Value::T } else { Value::NIL })
        });
        self.def_builtin("INPUT-STREAM-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "INPUT-STREAM-P requires 1 argument", Value::NIL));
            }
            if !vm.is_stream_value(args[0]) {
                return Err(vm.make_error("TYPE-ERROR", "Expected a STREAM", args[0]));
            }
            Ok(if vm.is_input_stream(args[0]) { Value::T } else { Value::NIL })
        });
        self.def_builtin("OUTPUT-STREAM-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "OUTPUT-STREAM-P requires 1 argument", Value::NIL));
            }
            if !vm.is_stream_value(args[0]) {
                return Err(vm.make_error("TYPE-ERROR", "Expected a STREAM", args[0]));
            }
            Ok(if vm.is_output_stream(args[0]) { Value::T } else { Value::NIL })
        });
        self.def_builtin("INTERACTIVE-STREAM-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "INTERACTIVE-STREAM-P requires 1 argument", Value::NIL));
            }
            if !vm.is_stream_value(args[0]) {
                return Err(vm.make_error("TYPE-ERROR", "Expected a STREAM", args[0]));
            }
            Ok(Value::NIL)
        });
        self.def_builtin("OPEN-STREAM-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "OPEN-STREAM-P requires 1 argument", Value::NIL));
            }
            let s = args[0];
            if !vm.is_stream_value(s) {
                return Err(vm.make_error("TYPE-ERROR", "Expected a STREAM", s));
            }
            if let Some((1, idx)) = s.as_vector()
                && let Some(&mode) = vm.string_stream_modes.get(&idx)
            {
                return Ok(if mode != 3 { Value::T } else { Value::NIL });
            }
            if s.as_instance().is_some() && vm.is_fd_stream(s) {
                return Ok(if vm.is_fd_stream_open(s) { Value::T } else { Value::NIL });
            }
            Ok(if !vm.closed_streams.contains(&s.0) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("STREAM-ELEMENT-TYPE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "STREAM-ELEMENT-TYPE requires 1 argument", Value::NIL));
            }
            if !vm.is_stream_value(args[0]) {
                return Err(vm.make_error("TYPE-ERROR", "Expected a STREAM", args[0]));
            }
            if let Some(id) = vm.fd_stream_id(args[0])
                && vm
                    .os_state
                    .borrow()
                    .fd_streams
                    .get(&id)
                    .is_some_and(|fd| fd.binary)
            {
                let ubyte = vm.heap.symbols.intern_cl("UNSIGNED-BYTE");
                return Ok(vm.heap.list(&[ubyte, Value::from_fixnum(8)]));
            }
            if let Some((1, idx)) = args[0].as_vector()
                && let Some(&(signed, bits)) = vm.file_stream_elem_types.get(&idx)
            {
                let sym = vm
                    .heap
                    .symbols
                    .intern_cl(if signed { "SIGNED-BYTE" } else { "UNSIGNED-BYTE" });
                return Ok(vm.heap.list(&[sym, Value::from_fixnum(i64::from(bits))]));
            }
            Ok(vm.heap.symbols.intern_cl("CHARACTER"))
        });
        self.def_builtin("CLEAR-INPUT", |vm, args| {
            if args.len() > 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CLEAR-INPUT takes at most 1 argument", Value::NIL));
            }
            let stream_arg = args.first().copied().unwrap_or(Value::NIL);
            if !stream_arg.is_nil() && stream_arg != Value::T && !vm.is_stream_value(stream_arg) {
                return Err(vm.make_error("TYPE-ERROR", "Expected stream, NIL, or T in CLEAR-INPUT", stream_arg));
            }
            let target = vm.resolve_stream_target(stream_arg, false);
            if target.as_instance().is_some() && vm.is_gray_stream(target) {
                vm.gray_clear_input(target)?;
            }
            Ok(Value::NIL)
        });
        self.def_builtin("MAKE-BROADCAST-STREAM", |vm, args| {
            for &s in args {
                if !vm.is_stream_value(s) || !vm.is_output_stream(s) {
                    return Err(vm.make_error("TYPE-ERROR", "Expected an output STREAM", s));
                }
            }
            let tag = vm.heap.symbols.intern(":RUCL-STREAM");
            let kind = vm.heap.symbols.intern(":BROADCAST");
            let list = vm.heap.list(args);
            Ok(vm.heap.alloc_vector(vec![tag, kind, list]))
        });
        self.def_builtin("BROADCAST-STREAM-STREAMS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "BROADCAST-STREAM-STREAMS requires 1 argument", Value::NIL));
            }
            if vm.stream_compound_kind(args[0]) == Some("BROADCAST")
                && let Some((_, v_idx)) = args[0].as_vector()
                && let rucl_core::SpecializedVector::General(items) =
                    &vm.heap.vectors[v_idx as usize]
            {
                return Ok(items[2]);
            }
            Err(vm.make_error("TYPE-ERROR", "Expected a BROADCAST-STREAM", args[0]))
        });
        self.def_builtin("MAKE-CONCATENATED-STREAM", |vm, args| {
            for &s in args {
                if !vm.is_stream_value(s) || !vm.is_input_stream(s) {
                    return Err(vm.make_error("TYPE-ERROR", "Expected an input STREAM", s));
                }
            }
            let tag = vm.heap.symbols.intern(":RUCL-STREAM");
            let kind = vm.heap.symbols.intern(":CONCATENATED");
            let list = vm.heap.list(args);
            Ok(vm.heap.alloc_vector(vec![tag, kind, list]))
        });
        self.def_builtin("CONCATENATED-STREAM-STREAMS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CONCATENATED-STREAM-STREAMS requires 1 argument", Value::NIL));
            }
            if vm.stream_compound_kind(args[0]) == Some("CONCATENATED")
                && let Some((_, v_idx)) = args[0].as_vector()
                && let rucl_core::SpecializedVector::General(items) =
                    &vm.heap.vectors[v_idx as usize]
            {
                return Ok(items[2]);
            }
            Err(vm.make_error("TYPE-ERROR", "Expected a CONCATENATED-STREAM", args[0]))
        });
        self.def_builtin("MAKE-TWO-WAY-STREAM", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "MAKE-TWO-WAY-STREAM requires 2 arguments", Value::NIL));
            }
            if !vm.is_stream_value(args[0]) || !vm.is_input_stream(args[0]) {
                return Err(vm.make_error("TYPE-ERROR", "Expected an input STREAM", args[0]));
            }
            if !vm.is_stream_value(args[1]) || !vm.is_output_stream(args[1]) {
                return Err(vm.make_error("TYPE-ERROR", "Expected an output STREAM", args[1]));
            }
            let tag = vm.heap.symbols.intern(":RUCL-STREAM");
            let kind = vm.heap.symbols.intern(":TWO-WAY");
            Ok(vm.heap.alloc_vector(vec![tag, kind, args[0], args[1]]))
        });
        self.def_builtin("TWO-WAY-STREAM-INPUT-STREAM", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "TWO-WAY-STREAM-INPUT-STREAM requires 1 argument", Value::NIL));
            }
            if vm.stream_compound_kind(args[0]) == Some("TWO-WAY")
                && let Some((_, v_idx)) = args[0].as_vector()
                && let rucl_core::SpecializedVector::General(items) =
                    &vm.heap.vectors[v_idx as usize]
            {
                return Ok(items[2]);
            }
            Err(vm.make_error("TYPE-ERROR", "Expected a TWO-WAY-STREAM", args[0]))
        });
        self.def_builtin("TWO-WAY-STREAM-OUTPUT-STREAM", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "TWO-WAY-STREAM-OUTPUT-STREAM requires 1 argument", Value::NIL));
            }
            if vm.stream_compound_kind(args[0]) == Some("TWO-WAY")
                && let Some((_, v_idx)) = args[0].as_vector()
                && let rucl_core::SpecializedVector::General(items) =
                    &vm.heap.vectors[v_idx as usize]
            {
                return Ok(items[3]);
            }
            Err(vm.make_error("TYPE-ERROR", "Expected a TWO-WAY-STREAM", args[0]))
        });
        self.def_builtin("MAKE-ECHO-STREAM", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "MAKE-ECHO-STREAM requires 2 arguments", Value::NIL));
            }
            if !vm.is_stream_value(args[0]) || !vm.is_input_stream(args[0]) {
                return Err(vm.make_error("TYPE-ERROR", "Expected an input STREAM", args[0]));
            }
            if !vm.is_stream_value(args[1]) || !vm.is_output_stream(args[1]) {
                return Err(vm.make_error("TYPE-ERROR", "Expected an output STREAM", args[1]));
            }
            let tag = vm.heap.symbols.intern(":RUCL-STREAM");
            let kind = vm.heap.symbols.intern(":ECHO");
            Ok(vm.heap.alloc_vector(vec![tag, kind, args[0], args[1]]))
        });
        self.def_builtin("ECHO-STREAM-INPUT-STREAM", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ECHO-STREAM-INPUT-STREAM requires 1 argument", Value::NIL));
            }
            if vm.stream_compound_kind(args[0]) == Some("ECHO")
                && let Some((_, v_idx)) = args[0].as_vector()
                && let rucl_core::SpecializedVector::General(items) =
                    &vm.heap.vectors[v_idx as usize]
            {
                return Ok(items[2]);
            }
            Err(vm.make_error("TYPE-ERROR", "Expected an ECHO-STREAM", args[0]))
        });
        self.def_builtin("ECHO-STREAM-OUTPUT-STREAM", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ECHO-STREAM-OUTPUT-STREAM requires 1 argument", Value::NIL));
            }
            if vm.stream_compound_kind(args[0]) == Some("ECHO")
                && let Some((_, v_idx)) = args[0].as_vector()
                && let rucl_core::SpecializedVector::General(items) =
                    &vm.heap.vectors[v_idx as usize]
            {
                return Ok(items[3]);
            }
            Err(vm.make_error("TYPE-ERROR", "Expected an ECHO-STREAM", args[0]))
        });
        self.def_builtin("MAKE-SYNONYM-STREAM", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "MAKE-SYNONYM-STREAM requires 1 argument", Value::NIL));
            }
            if !args[0].is_symbol() {
                return Err(vm.make_error("TYPE-ERROR", "Expected a SYMBOL", args[0]));
            }
            let tag = vm.heap.symbols.intern(":RUCL-STREAM");
            let kind = vm.heap.symbols.intern(":SYNONYM");
            Ok(vm.heap.alloc_vector(vec![tag, kind, args[0]]))
        });
        self.def_builtin("SYNONYM-STREAM-SYMBOL", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SYNONYM-STREAM-SYMBOL requires 1 argument", Value::NIL));
            }
            if vm.stream_compound_kind(args[0]) == Some("SYNONYM")
                && let Some((_, v_idx)) = args[0].as_vector()
                && let rucl_core::SpecializedVector::General(items) =
                    &vm.heap.vectors[v_idx as usize]
            {
                return Ok(items[2]);
            }
            Err(vm.make_error("TYPE-ERROR", "Expected a SYNONYM-STREAM", args[0]))
        });
        self.def_builtin("WRITE-SEQUENCE", Vm::eval_write_sequence);
        self.def_builtin("READ-SEQUENCE", Vm::eval_read_sequence);
        self.def_builtin("READ-BYTE", |vm, args| {
            if args.is_empty() || args.len() > 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "READ-BYTE requires 1 to 3 arguments", Value::NIL));
            }
            let stream_val = args[0];
            if !vm.is_stream_value(stream_val) {
                return Err(vm.make_error("TYPE-ERROR", "Expected a STREAM in READ-BYTE", stream_val));
            }
            let eof_error_p = !args.get(1).is_some_and(|v| v.is_nil());
            let eof_value = args.get(2).copied().unwrap_or(Value::NIL);
            let target = vm.resolve_stream_target(stream_val, false);
            if target.as_instance().is_some() {
                if vm.is_fd_stream(target) {
                    return match vm.fd_stream_read_byte(target)? {
                        Some(b) => Ok(Value::from_fixnum(i64::from(b))),
                        None if eof_error_p => {
                            Err(vm.make_error("END-OF-FILE", "End of file in READ-BYTE", stream_val))
                        }
                        None => Ok(eof_value),
                    };
                }
                if vm.is_gray_stream(target) {
                    return match vm.gray_read_byte(target)? {
                        Some(b) => Ok(Value::from_fixnum(b)),
                        None if eof_error_p => {
                            Err(vm.make_error("END-OF-FILE", "End of file in READ-BYTE", stream_val))
                        }
                        None => Ok(eof_value),
                    };
                }
            }
            if let Some(s_idx) = vm.resolve_input_stream_idx(stream_val)?
                && let Some(val) = vm.read_binary_int_from_stream(s_idx)
            {
                vm.echo_byte_for_stream(stream_val, val)?;
                return Ok(val);
            }
            if eof_error_p {
                Err(vm.make_error("END-OF-FILE", "End of file in READ-BYTE", stream_val))
            } else {
                Ok(eof_value)
            }
        });
        self.def_builtin("WRITE-BYTE", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "WRITE-BYTE requires 2 arguments", Value::NIL));
            }
            let int_val = if let Some(n) = args[0].as_fixnum() {
                rucl_core::BigInt::from_i64(n)
            } else if let Some(bi) = vm.heap.get_bigint(args[0]) {
                bi.clone()
            } else {
                return Err(vm.make_error("TYPE-ERROR", "Expected INTEGER in WRITE-BYTE", args[0]));
            };
            if !vm.is_stream_value(args[1]) || !vm.is_output_stream(args[1]) {
                return Err(vm.make_error("TYPE-ERROR", "Expected output STREAM in WRITE-BYTE", args[1]));
            }
            let target = vm.resolve_stream_target(args[1], true);
            if target.as_instance().is_some() {
                let low_byte = (int_val.to_i64().unwrap_or(0) & 0xFF) as u8;
                if vm.is_fd_stream(target) {
                    let _ = vm.fd_stream_write_byte(target, low_byte)?;
                } else if vm.is_gray_stream(target) {
                    vm.gray_write_byte(target, int_val.to_i64().unwrap_or(0))?;
                }
            } else if let Some((1, idx)) = target.as_vector() {
                vm.write_binary_int_to_stream(idx, args[0])?;
            }
            Ok(args[0])
        });
        self.def_builtin("FRESH-LINE", |vm, args| {
            if args.len() > 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FRESH-LINE takes at most 1 argument",
                    Value::NIL,
                ));
            }
            let stream_opt = args.first().copied();
            let target = vm.resolve_stream_target(stream_opt.unwrap_or(Value::NIL), true);
            if target.as_instance().is_some() && vm.is_gray_stream(target) {
                return Ok(if vm.gray_fresh_line(target)? {
                    Value::T
                } else {
                    Value::NIL
                });
            }
            if vm.output_stream_at_line_start(stream_opt) {
                Ok(Value::NIL)
            } else {
                vm.write_str_to_stream(stream_opt, "\n");
                Ok(Value::T)
            }
        });
        self.def_builtin("FILE-STRING-LENGTH", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FILE-STRING-LENGTH requires 2 arguments",
                    Value::NIL,
                ));
            }
            if !vm.is_stream_value(args[0]) || !vm.is_output_stream(args[0]) {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "Expected output STREAM in FILE-STRING-LENGTH",
                    args[0],
                ));
            }
            if vm.stream_compound_kind(args[0]) == Some("BROADCAST")
                && let Some((_, v_idx)) = args[0].as_vector()
                && let rucl_core::SpecializedVector::General(items) =
                    &vm.heap.vectors[v_idx as usize]
            {
                let sub = vm
                    .heap
                    .list_to_vec(items.get(2).copied().unwrap_or(Value::NIL))
                    .unwrap_or_default();
                if sub.is_empty() {
                    if args[1].as_char().is_some() || vm.heap.get_str(args[1]).is_some() {
                        return Ok(Value::from_fixnum(1));
                    }
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Expected STRING or CHARACTER in FILE-STRING-LENGTH",
                        args[1],
                    ));
                }
            }
            if let Some(ch) = args[1].as_char() {
                let mut buf = [0u8; 4];
                return Ok(Value::from_fixnum(ch.encode_utf8(&mut buf).len() as i64));
            }
            if let Some(s) = vm.heap.get_str(args[1]) {
                return Ok(Value::from_fixnum(s.len() as i64));
            }
            Err(vm.make_error(
                "TYPE-ERROR",
                "Expected STRING or CHARACTER in FILE-STRING-LENGTH",
                args[1],
            ))
        });
        self.def_builtin("STREAM-EXTERNAL-FORMAT", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "STREAM-EXTERNAL-FORMAT requires 1 argument",
                    Value::NIL,
                ));
            }
            if !vm.is_stream_value(args[0]) {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "STREAM-EXTERNAL-FORMAT expects a STREAM",
                    args[0],
                ));
            }
            let kw = vm.heap.symbols.intern_in(vm.heap.symbols.keyword_pkg, "DEFAULT");
            Ok(Value::from_symbol_raw(kw.0))
        });
        self.def_builtin("OPEN", Vm::eval_open);
        self.def_builtin("FILE-POSITION", Vm::eval_file_position);
        self.def_builtin("FILE-LENGTH", Vm::eval_file_length);
        self.def_builtin("RENAME-FILE", Vm::eval_rename_file);
        self.def_builtin("FILE-AUTHOR", Vm::eval_file_author);
        self.def_builtin("PATHNAME-MATCH-P", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PATHNAME-MATCH-P requires 2 arguments",
                    Value::NIL,
                ));
            }
            fn is_kw_sym(vm: &Vm, v: Value, name: &str) -> bool {
                v.as_symbol_raw()
                    .is_some_and(|sr| vm.heap.symbols.name(SymbolId(sr)) == name)
            }
            fn comp_matches(vm: &Vm, a: Value, wild: Value, logical: bool) -> bool {
                if wild.is_nil() || is_kw_sym(vm, wild, "WILD") {
                    return true;
                }
                if a.is_nil() {
                    return wild.is_nil();
                }
                if let (Some(sa), Some(sb)) = (vm.heap.get_str(a), vm.heap.get_str(wild)) {
                    return if logical {
                        Vm::wildcard_match(&sb.to_ascii_uppercase(), &sa.to_ascii_uppercase())
                    } else {
                        Vm::wildcard_match(&sb, &sa)
                    };
                }
                vm.values_equal(a, wild)
            }
            fn segs_match(vm: &Vm, a: &[Value], w: &[Value], logical: bool) -> bool {
                if w.is_empty() {
                    return a.is_empty();
                }
                if is_kw_sym(vm, w[0], "WILD-INFERIORS") {
                    for skip in 0..=a.len() {
                        if segs_match(vm, &a[skip..], &w[1..], logical) {
                            return true;
                        }
                    }
                    return false;
                }
                if a.is_empty() {
                    return false;
                }
                if is_kw_sym(vm, w[0], "WILD") || comp_matches(vm, a[0], w[0], logical) {
                    return segs_match(vm, &a[1..], &w[1..], logical);
                }
                false
            }
            fn dir_matches(vm: &Vm, d1: Value, d2: Value, logical: bool) -> bool {
                if d2.is_nil() || is_kw_sym(vm, d2, "WILD") {
                    return true;
                }
                if is_kw_sym(vm, d2, "UNSPECIFIC") {
                    return is_kw_sym(vm, d1, "UNSPECIFIC");
                }
                let Ok(s2) = vm.heap.list_to_vec(d2) else {
                    return vm.values_equal(d1, d2);
                };
                if d1.is_nil() {
                    return !s2.is_empty()
                        && is_kw_sym(vm, s2[0], "RELATIVE")
                        && s2[1..].iter().all(|&x| is_kw_sym(vm, x, "WILD-INFERIORS"));
                }
                let Ok(s1) = vm.heap.list_to_vec(d1) else {
                    return false;
                };
                if s1.is_empty() || s2.is_empty() || !vm.values_equal(s1[0], s2[0]) {
                    return false;
                }
                segs_match(vm, &s1[1..], &s2[1..], logical)
            }
            let pn = vm.pathname_from_designator(args[0])?;
            let wild = vm.pathname_from_designator(args[1])?;
            let s1 = vm.pathname_slots(pn).unwrap_or([Value::NIL; 6]);
            let s2 = vm.pathname_slots(wild).unwrap_or([Value::NIL; 6]);
            let logical = vm.is_logical_pathname_val(pn) || vm.is_logical_pathname_val(wild);
            let ok = comp_matches(vm, s1[0], s2[0], true)
                && comp_matches(vm, s1[1], s2[1], logical)
                && dir_matches(vm, s1[2], s2[2], logical)
                && comp_matches(vm, s1[3], s2[3], logical)
                && comp_matches(vm, s1[4], s2[4], logical)
                && comp_matches(vm, s1[5], s2[5], logical);
            Ok(if ok { Value::T } else { Value::NIL })
        });
        self.def_builtin("LOGICAL-PATHNAME", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "LOGICAL-PATHNAME requires 1 argument",
                    Value::NIL,
                ));
            }
            let pn = vm.pathname_from_designator(args[0])?;
            if !vm.is_logical_pathname_val(pn) {
                let exp = vm.heap.symbols.intern_cl("LOGICAL-PATHNAME");
                return Err(vm.make_type_error_with_expected(
                    args[0],
                    exp,
                    "Expected a LOGICAL-PATHNAME or logical namestring",
                ));
            }
            Ok(pn)
        });
        self.def_builtin("TRANSLATE-LOGICAL-PATHNAME", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "TRANSLATE-LOGICAL-PATHNAME requires pathspec and keyword pairs",
                    Value::NIL,
                ));
            }
            vm.translate_logical_pathname_val(args[0])
        });
        self.def_builtin("LOAD-LOGICAL-PATHNAME-TRANSLATIONS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "LOAD-LOGICAL-PATHNAME-TRANSLATIONS requires 1 argument",
                    Value::NIL,
                ));
            }
            let Some(host_s) = vm.is_real_str(args[0]).then(|| vm.heap.get_str(args[0])).flatten() else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "Expected host STRING",
                    args[0],
                ));
            };
            if vm.logical_hosts.contains_key(&host_s.to_ascii_uppercase()) {
                Ok(Value::NIL)
            } else {
                Err(vm.make_error(
                    "FILE-ERROR",
                    "Unknown logical pathname host",
                    args[0],
                ))
            }
        });
        self.def_builtin("LOGICAL-PATHNAME-TRANSLATIONS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "LOGICAL-PATHNAME-TRANSLATIONS requires 1 argument",
                    Value::NIL,
                ));
            }
            let Some(host_s) = vm.is_real_str(args[0]).then(|| vm.heap.get_str(args[0])).flatten() else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "Expected host STRING",
                    args[0],
                ));
            };
            let Some(pairs) = vm.logical_hosts.get(&host_s.to_ascii_uppercase()).cloned() else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "Host is not a defined logical pathname host",
                    args[0],
                ));
            };
            let items: Vec<Value> = pairs
                .into_iter()
                .map(|(f, t)| {
                    let fv = vm.parse_pathname_str(&f);
                    let tv = vm.parse_pathname_str(&t);
                    vm.heap.list(&[fv, tv])
                })
                .collect();
            Ok(vm.heap.list(&items))
        });
        self.def_builtin("DIRECTORY", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error("PROGRAM-ERROR", "DIRECTORY requires pathspec and keyword pairs", Value::NIL));
            }
            let p = vm.resolve_pathspec_str(args[0])?;
            let resolved = vm.resolve_default_pathname(std::path::Path::new(&p));
            if p.contains('*') || p.contains('?') {
                let dir = resolved
                    .parent()
                    .filter(|d| !d.as_os_str().is_empty())
                    .unwrap_or_else(|| std::path::Path::new("."));
                let pat = resolved
                    .file_name()
                    .map_or_else(|| "*".to_string(), |s| s.to_string_lossy().into_owned());
                let mut out = Vec::new();
                if let Ok(entries) = std::fs::read_dir(dir) {
                    for entry in entries.flatten() {
                        let fname = entry.file_name().to_string_lossy().into_owned();
                        if !Vm::wildcard_match(&pat, &fname) {
                            continue;
                        }
                        if let Ok(canon) = std::fs::canonicalize(entry.path()) {
                            let s = canon.to_string_lossy().into_owned();
                            out.push(vm.parse_pathname_str(&s));
                        }
                    }
                }
                return Ok(vm.heap.list(&out));
            }
            if resolved.exists()
                && let Ok(canon) = std::fs::canonicalize(&resolved)
            {
                let s = canon.to_string_lossy().into_owned();
                let v = vm.parse_pathname_str(&s);
                return Ok(vm.heap.list(&[v]));
            }
            Ok(Value::NIL)
        });
        self.def_builtin("READ-DELIMITED-LIST", |vm, args| {
            if args.is_empty() || args.len() > 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "READ-DELIMITED-LIST requires 1 to 3 arguments", Value::NIL));
            }
            let delim = args[0]
                .as_char()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER delimiter", args[0]))?;
            let stream_val = args.get(1).copied().unwrap_or(Value::NIL);
            let mut items = Vec::new();
            if let Some(s_idx) = vm.resolve_input_stream_idx(stream_val)? {
                loop {
                    let snapshot = match &vm.heap.vectors[s_idx] {
                        rucl_core::SpecializedVector::String(s) => s.clone(),
                        _ => String::new(),
                    };
                    let trimmed = snapshot.trim_start();
                    let ws_bytes = snapshot.len() - trimmed.len();
                    if let Some(first) = trimmed.chars().next() {
                        if first == delim {
                            if let rucl_core::SpecializedVector::String(buf) =
                                &mut vm.heap.vectors[s_idx]
                            {
                                buf.drain(..ws_bytes + first.len_utf8());
                            }
                            break;
                        }
                        if let Some((val, consumed)) = vm.read_one_from_str(trimmed, false)? {
                            if let rucl_core::SpecializedVector::String(buf) =
                                &mut vm.heap.vectors[s_idx]
                            {
                                let total = (ws_bytes + consumed).min(buf.len());
                                buf.drain(..total);
                            }
                            items.push(val);
                            continue;
                        }
                    }
                    return Err(vm.make_error(
                        "END-OF-FILE",
                        "Unexpected EOF in READ-DELIMITED-LIST",
                        stream_val,
                    ));
                }
            }
            Ok(vm.heap.list(&items))
        });

        // Environment & Time Builtins
        self.def_builtin("SLEEP", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SLEEP requires 1 argument", Value::NIL));
            }
            let secs = vm.num_to_f64(args[0])?;
            if secs < 0.0 || secs.is_nan() {
                return Err(vm.make_error("TYPE-ERROR", "SLEEP expects non-negative REAL", args[0]));
            }
            if secs > 0.0 && secs < 0.05 {
                std::thread::sleep(std::time::Duration::from_secs_f64(secs));
            }
            Ok(Value::NIL)
        });
        self.def_builtin("APROPOS-LIST", |vm, args| {
            vm.eval_apropos(args, true)
        });
        self.def_builtin("APROPOS", |vm, args| {
            let _ = vm.eval_apropos(args, false)?;
            vm.multiple_values.clear();
            vm.multiple_values_zero = true;
            Ok(Value::NIL)
        });
        self.def_builtin("USER-HOMEDIR-PATHNAME", |vm, args| {
            if args.len() > 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "USER-HOMEDIR-PATHNAME takes at most 1 argument", Value::NIL));
            }
            let mut home = std::env::var("HOME").unwrap_or_else(|_| "/tmp/".to_string());
            if !home.ends_with('/') {
                home.push('/');
            }
            Ok(vm.parse_pathname_str(&home))
        });
        self.def_builtin("ROOM", |vm, args| {
            if args.len() > 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ROOM takes at most 1 argument", Value::NIL));
            }
            if let Some(&arg) = args.first()
                && !arg.is_nil()
                && arg != Value::T
                && vm.designator_str(arg) != "DEFAULT"
            {
                return Err(vm.make_error("TYPE-ERROR", "ROOM expects NIL, T, or :DEFAULT", arg));
            }
            let report = vm.format_room_report();
            vm.write_str_to_stream(None, &report);
            vm.multiple_values.clear();
            vm.multiple_values_zero = true;
            Ok(Value::NIL)
        });
        // `INSPECT` and `DESCRIBE` are registered in `Vm::register_debug_builtins` (`debug.rs`).
        self.def_builtin("LISP-IMPLEMENTATION-TYPE", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "LISP-IMPLEMENTATION-TYPE takes 0 arguments", Value::NIL));
            }
            Ok(vm.heap.alloc_str("RUCL"))
        });
        self.def_builtin("LISP-IMPLEMENTATION-VERSION", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "LISP-IMPLEMENTATION-VERSION takes 0 arguments", Value::NIL));
            }
            Ok(vm.heap.alloc_str("0.1.0"))
        });
        self.def_builtin("SOFTWARE-TYPE", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "SOFTWARE-TYPE takes 0 arguments", Value::NIL));
            }
            Ok(vm.heap.alloc_str(std::env::consts::OS))
        });
        self.def_builtin("SOFTWARE-VERSION", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "SOFTWARE-VERSION takes 0 arguments", Value::NIL));
            }
            Ok(vm.heap.alloc_str("24.0"))
        });
        self.def_builtin("MACHINE-TYPE", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "MACHINE-TYPE takes 0 arguments", Value::NIL));
            }
            Ok(vm.heap.alloc_str(std::env::consts::ARCH))
        });
        self.def_builtin("MACHINE-VERSION", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "MACHINE-VERSION takes 0 arguments", Value::NIL));
            }
            Ok(vm.heap.alloc_str(std::env::consts::ARCH))
        });
        self.def_builtin("MACHINE-INSTANCE", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "MACHINE-INSTANCE takes 0 arguments", Value::NIL));
            }
            Ok(vm.heap.alloc_str("localhost"))
        });
        self.def_builtin("SHORT-SITE-NAME", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "SHORT-SITE-NAME takes 0 arguments", Value::NIL));
            }
            Ok(Value::NIL)
        });
        self.def_builtin("LONG-SITE-NAME", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "LONG-SITE-NAME takes 0 arguments", Value::NIL));
            }
            Ok(Value::NIL)
        });
        self.def_builtin("GET-UNIVERSAL-TIME", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "GET-UNIVERSAL-TIME takes 0 arguments", Value::NIL));
            }
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
                + 2_208_988_800;
            Ok(Value::from_fixnum(secs as i64))
        });
        let internal_time_fn: crate::BuiltinFn = |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "GET-INTERNAL-*-TIME takes 0 arguments", Value::NIL));
            }
            let us = vm.start_instant.elapsed().as_micros() as i64;
            Ok(Value::from_fixnum(us))
        };
        self.def_builtin("GET-INTERNAL-REAL-TIME", internal_time_fn);
        self.def_builtin("GET-INTERNAL-RUN-TIME", internal_time_fn);
        self.def_builtin("DECODE-UNIVERSAL-TIME", Vm::eval_decode_universal_time);
        self.def_builtin("ENCODE-UNIVERSAL-TIME", Vm::eval_encode_universal_time);
        self.def_builtin("GET-DECODED-TIME", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "GET-DECODED-TIME takes 0 arguments", Value::NIL));
            }
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
                + 2_208_988_800;
            vm.eval_decode_universal_time(&[Value::from_fixnum(secs as i64)])
        });
        self.def_builtin("CONSTANTLY", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            Ok(vm.alloc_native_closure(crate::NativeClosure::Constantly { val }))
        });
        self.def_builtin("PACKAGEP", |vm, args| {
            let is_pkg = args
                .first()
                .and_then(|v| v.as_instance())
                .is_some_and(|(cid, _)| cid == vm.package_class_id);
            Ok(if is_pkg { Value::T } else { Value::NIL })
        });
        self.def_builtin("FIND-PACKAGE", |vm, args| {
            let Some(&arg) = args.first() else {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FIND-PACKAGE requires 1 arg",
                    Value::NIL,
                ));
            };
            Ok(match vm.resolve_package_id(arg) {
                Some(pid) => vm.package_value(pid),
                None => Value::NIL,
            })
        });
        self.def_builtin("USE-PACKAGE", |vm, args| {
            let Some(&to_use) = args.first() else {
                return Err(vm.make_error("PROGRAM-ERROR", "USE-PACKAGE requires 1-2 args", Value::NIL));
            };
            let target_pkg = if let Some(&p) = args.get(1) {
                vm.resolve_package_id(p).ok_or_else(|| {
                    vm.make_error("PACKAGE-ERROR", &format!("Package {} not found", vm.heap.prin1(p)), p)
                })?
            } else {
                vm.current_package_id()
            };
            let items = if to_use.is_nil() {
                Vec::new()
            } else if to_use.is_cons() {
                vm.heap
                    .list_to_vec(to_use)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, to_use))?
            } else {
                vec![to_use]
            };
            for item in items {
                let uid = vm.resolve_package_id(item).ok_or_else(|| {
                    vm.make_error("PACKAGE-ERROR", &format!("Package {} not found", vm.heap.prin1(item)), item)
                })?;
                vm.heap.symbols.use_package(target_pkg, uid);
            }
            Ok(Value::T)
        });
        self.def_builtin("UNUSE-PACKAGE", |vm, args| {
            let Some(&to_unuse) = args.first() else {
                return Err(vm.make_error("PROGRAM-ERROR", "UNUSE-PACKAGE requires 1-2 args", Value::NIL));
            };
            let target_pkg = if let Some(&p) = args.get(1) {
                vm.resolve_package_id(p).ok_or_else(|| {
                    vm.make_error("PACKAGE-ERROR", &format!("Package {} not found", vm.heap.prin1(p)), p)
                })?
            } else {
                vm.current_package_id()
            };
            let items = if to_unuse.is_nil() {
                Vec::new()
            } else if to_unuse.is_cons() {
                vm.heap
                    .list_to_vec(to_unuse)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, to_unuse))?
            } else {
                vec![to_unuse]
            };
            for item in items {
                let uid = vm.resolve_package_id(item).ok_or_else(|| {
                    vm.make_error("PACKAGE-ERROR", &format!("Package {} not found", vm.heap.prin1(item)), item)
                })?;
                vm.heap.symbols.unuse_package(target_pkg, uid);
            }
            Ok(Value::T)
        });
        self.def_builtin("PACKAGE-NAME", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PACKAGE-NAME requires 1 arg",
                    Value::NIL,
                ));
            }
            let arg = args[0];
            let Some(pid) = vm.resolve_package_id(arg) else {
                let is_pkg_designator = arg.as_vector().is_some_and(|(sub, _)| sub == 8)
                    || arg.as_symbol_raw().is_some()
                    || arg.as_char().is_some()
                    || vm.heap.get_str(arg).is_some();
                if !is_pkg_designator {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Expected a package designator in PACKAGE-NAME",
                        arg,
                    ));
                }
                vm.signal_continuable_package_error(
                    &format!("Package {} not found", vm.heap.prin1(arg)),
                    arg,
                )?;
                return Ok(Value::NIL);
            };
            if vm.heap.symbols.is_package_deleted(pid) {
                return Ok(Value::NIL);
            }
            let pkg_name = vm.heap.symbols.package_name(pid).to_string();
            Ok(vm.heap.alloc_str(&pkg_name))
        });
        self.def_builtin("PACKAGE-NICKNAMES", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PACKAGE-NICKNAMES requires 1 arg",
                    Value::NIL,
                ));
            }
            let arg = args[0];
            let Some(pid) = vm.resolve_package_id(arg) else {
                let is_pkg_designator = arg.as_vector().is_some_and(|(sub, _)| sub == 8)
                    || arg.as_symbol_raw().is_some()
                    || arg.as_char().is_some()
                    || vm.heap.get_str(arg).is_some();
                if !is_pkg_designator {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Expected a package designator in PACKAGE-NICKNAMES",
                        arg,
                    ));
                }
                vm.signal_continuable_package_error(
                    &format!("Package {} not found", vm.heap.prin1(arg)),
                    arg,
                )?;
                return Ok(Value::NIL);
            };
            if vm.heap.symbols.is_package_deleted(pid) {
                return Ok(Value::NIL);
            }
            let nicks: Vec<String> = vm.heap.symbols.package_nicknames(pid).to_vec();
            let vals: Vec<Value> = nicks.iter().map(|s| vm.heap.alloc_str(s)).collect();
            Ok(vm.heap.list(&vals))
        });
        self.def_builtin("PACKAGE-USE-LIST", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PACKAGE-USE-LIST requires 1 arg",
                    Value::NIL,
                ));
            }
            let arg = args[0];
            let Some(pid) = vm.resolve_package_id(arg) else {
                let is_pkg_designator = arg.as_vector().is_some_and(|(sub, _)| sub == 8)
                    || arg.as_symbol_raw().is_some()
                    || arg.as_char().is_some()
                    || vm.heap.get_str(arg).is_some();
                if !is_pkg_designator {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Expected a package designator in PACKAGE-NICKNAMES",
                        arg,
                    ));
                }
                vm.signal_continuable_package_error(
                    &format!("Package {} not found", vm.heap.prin1(arg)),
                    arg,
                )?;
                return Ok(Value::NIL);
            };
            if vm.heap.symbols.is_package_deleted(pid) {
                return Ok(Value::NIL);
            }
            let uses = vm.heap.symbols.package_use_list(pid).to_vec();
            let vals: Vec<Value> = uses.into_iter().map(|p| vm.package_value(p)).collect();
            Ok(vm.heap.list(&vals))
        });
        self.def_builtin("PACKAGE-USED-BY-LIST", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PACKAGE-USED-BY-LIST requires 1 arg",
                    Value::NIL,
                ));
            }
            let arg = args[0];
            let Some(pid) = vm.resolve_package_id(arg) else {
                let is_pkg_designator = arg.as_vector().is_some_and(|(sub, _)| sub == 8)
                    || arg.as_symbol_raw().is_some()
                    || arg.as_char().is_some()
                    || vm.heap.get_str(arg).is_some();
                if !is_pkg_designator {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Expected a package designator in PACKAGE-NICKNAMES",
                        arg,
                    ));
                }
                vm.signal_continuable_package_error(
                    &format!("Package {} not found", vm.heap.prin1(arg)),
                    arg,
                )?;
                return Ok(Value::NIL);
            };
            if vm.heap.symbols.is_package_deleted(pid) {
                return Ok(Value::NIL);
            }
            let used_by = vm.heap.symbols.package_used_by_list(pid);
            let vals: Vec<Value> = used_by.into_iter().map(|p| vm.package_value(p)).collect();
            Ok(vm.heap.list(&vals))
        });
        self.def_builtin("PACKAGE-SHADOWING-SYMBOLS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PACKAGE-SHADOWING-SYMBOLS requires 1 arg",
                    Value::NIL,
                ));
            }
            let arg = args[0];
            let Some(pid) = vm.resolve_package_id(arg) else {
                let is_pkg_designator = arg.as_vector().is_some_and(|(sub, _)| sub == 8)
                    || arg.as_symbol_raw().is_some()
                    || arg.as_char().is_some()
                    || vm.heap.get_str(arg).is_some();
                if !is_pkg_designator {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Expected a package designator in PACKAGE-NICKNAMES",
                        arg,
                    ));
                }
                vm.signal_continuable_package_error(
                    &format!("Package {} not found", vm.heap.prin1(arg)),
                    arg,
                )?;
                return Ok(Value::NIL);
            };
            if vm.heap.symbols.is_package_deleted(pid) {
                return Ok(Value::NIL);
            }
            let syms: Vec<Value> = vm
                .heap
                .symbols
                .package_shadowing_symbols(pid)
                .iter()
                .map(|&id| Value::from_symbol_raw(id.0))
                .collect();
            Ok(vm.heap.list(&syms))
        });
        self.def_builtin("LIST-ALL-PACKAGES", |vm, args| {
            if !args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "LIST-ALL-PACKAGES takes 0 args",
                    Value::NIL,
                ));
            }
            let pkgs = vm.heap.symbols.list_all_packages();
            let vals: Vec<Value> = pkgs.into_iter().map(|p| vm.package_value(p)).collect();
            Ok(vm.heap.list(&vals))
        });
        self.def_builtin("FIND-ALL-SYMBOLS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FIND-ALL-SYMBOLS requires 1 arg",
                    Value::NIL,
                ));
            }
            let name = vm.string_designator_exact(args[0])?;
            let syms: Vec<Value> = vm
                .heap
                .symbols
                .find_all_symbols(&name)
                .into_iter()
                .map(|id| Value::from_symbol_raw(id.0))
                .collect();
            Ok(vm.heap.list(&syms))
        });
        self.def_builtin("DELETE-PACKAGE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "DELETE-PACKAGE requires 1 arg",
                    Value::NIL,
                ));
            }
            let arg = args[0];
            let Some(pid) = vm.resolve_package_id(arg) else {
                let is_pkg_designator = arg.as_vector().is_some_and(|(sub, _)| sub == 8)
                    || arg.as_symbol_raw().is_some()
                    || arg.as_char().is_some()
                    || vm.heap.get_str(arg).is_some();
                if !is_pkg_designator {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Expected a package designator in PACKAGE-NICKNAMES",
                        arg,
                    ));
                }
                vm.signal_continuable_package_error(
                    &format!("Package {} not found", vm.heap.prin1(arg)),
                    arg,
                )?;
                return Ok(Value::NIL);
            };
            if !vm.heap.symbols.package_used_by_list(pid).is_empty() {
                vm.signal_continuable_package_error(
                    &format!(
                        "Package {} is used by other packages",
                        vm.heap.symbols.package_name(pid)
                    ),
                    arg,
                )?;
            }
            let deleted = vm.heap.symbols.delete_package(pid);
            Ok(if deleted { Value::T } else { Value::NIL })
        });
        self.def_builtin("RENAME-PACKAGE", |vm, args| {
            if args.len() < 2 || args.len() > 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "RENAME-PACKAGE requires 2 or 3 args",
                    Value::NIL,
                ));
            }
            let arg = args[0];
            let Some(pid) = vm.resolve_package_id(arg) else {
                let is_pkg_designator = arg.as_vector().is_some_and(|(sub, _)| sub == 8)
                    || arg.as_symbol_raw().is_some()
                    || arg.as_char().is_some()
                    || vm.heap.get_str(arg).is_some();
                if !is_pkg_designator {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Expected a package designator in PACKAGE-NICKNAMES",
                        arg,
                    ));
                }
                vm.signal_continuable_package_error(
                    &format!("Package {} not found", vm.heap.prin1(arg)),
                    arg,
                )?;
                return Ok(Value::NIL);
            };
            let new_name = vm.string_designator_exact(args[1])?;
            let mut nicks = Vec::new();
            if let Some(&nick_arg) = args.get(2) {
                let items = vm
                    .heap
                    .list_to_vec(nick_arg)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, nick_arg))?;
                for it in items {
                    nicks.push(vm.string_designator_exact(it)?);
                }
            }
            vm.heap
                .symbols
                .rename_package(pid, &new_name, &nicks)
                .map_err(|m| vm.make_error("PACKAGE-ERROR", &m, args[0]))?;
            Ok(vm.package_value(pid))
        });
        self.def_builtin("MAKE-PACKAGE", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-PACKAGE requires package-name and keyword pairs",
                    Value::NIL,
                ));
            }
            vm.validate_keyword_args(&args[1..], &["NICKNAMES", "USE"])?;
            let name = vm.string_designator_exact(args[0])?;
            if vm.heap.symbols.find_package(&name).is_some() {
                vm.signal_continuable_package_error(&format!("Package {name} already exists"), args[0])?;
            }
            let mut saw_nicks = false;
            let mut nicknames = Vec::new();
            let mut saw_use = false;
            let mut uses = Vec::new();
            for pair in args[1..].as_chunks::<2>().0 {
                match vm.designator_str(pair[0]).as_str() {
                    "NICKNAMES" if !saw_nicks => {
                        saw_nicks = true;
                        let items = vm
                            .heap
                            .list_to_vec(pair[1])
                            .map_err(|m| vm.make_error("TYPE-ERROR", &m, pair[1]))?;
                        for it in items {
                            let nick = vm.string_designator_exact(it)?;
                            if vm.heap.symbols.find_package(&nick).is_some() {
                                vm.signal_continuable_package_error(
                                    &format!("Package nickname {nick} already exists"),
                                    it,
                                )?;
                            } else {
                                nicknames.push(nick);
                            }
                        }
                    }
                    "USE" if !saw_use => {
                        saw_use = true;
                        let items = vm
                            .heap
                            .list_to_vec(pair[1])
                            .map_err(|m| vm.make_error("TYPE-ERROR", &m, pair[1]))?;
                        for it in items {
                            let pid = vm.resolve_package_id(it).ok_or_else(|| {
                                vm.make_error("PACKAGE-ERROR", "Used package does not exist", it)
                            })?;
                            uses.push(pid);
                        }
                    }
                    _ => {}
                }
            }
            let default_uses = [vm.heap.symbols.cl_pkg];
            let nick_refs: Vec<&str> = nicknames.iter().map(String::as_str).collect();
            let use_slice = if saw_use {
                uses.as_slice()
            } else {
                &default_uses
            };
            let pid = vm.heap.symbols.make_package(&name, &nick_refs, use_slice);
            Ok(vm.package_value(pid))
        });
        self.def_builtin("SYMBOL-PACKAGE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SYMBOL-PACKAGE requires 1 argument",
                    Value::NIL,
                ));
            }
            let sym_arg = args[0];
            let sym_raw = sym_arg.as_symbol_raw().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "SYMBOL-PACKAGE expects a SYMBOL", sym_arg)
            })?;
            let sym_id = SymbolId(sym_raw);
            if vm.heap.symbols.is_uninterned(sym_id) {
                return Ok(Value::NIL);
            }
            let pkg_id = vm.heap.symbols.get(sym_id).package;
            Ok(vm.package_value(pkg_id))
        });
        self.def_builtin("INTERN", |vm, args| {
            let name_arg = args.first().copied().unwrap_or(Value::NIL);
            let name = vm
                .heap
                .get_str(name_arg)
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "INTERN requires a STRING", name_arg))?;
            let pkg_id = vm.resolve_opt_package(args.get(1), name_arg)?;
            let (sym_id, prior_status) = vm.heap.symbols.intern_in_with_status(pkg_id, &name);
            let sym_val = Value::from_symbol_raw(sym_id.0);
            let st_val = vm.symbol_status_val(prior_status);
            vm.multiple_values = vec![sym_val, st_val];
            Ok(sym_val)
        });
        self.def_builtin("FIND-SYMBOL", |vm, args| {
            let name_arg = args.first().copied().unwrap_or(Value::NIL);
            let name = vm.heap.get_str(name_arg).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "FIND-SYMBOL requires a STRING", name_arg)
            })?;
            let pkg_id = vm.resolve_opt_package(args.get(1), name_arg)?;
            if let Some((sym_id, status)) = vm.heap.symbols.find_symbol_with_status(pkg_id, &name) {
                let sym_val = Value::from_symbol_raw(sym_id.0);
                let st_val = vm.symbol_status_val(Some(status));
                vm.multiple_values = vec![sym_val, st_val];
                Ok(sym_val)
            } else {
                vm.multiple_values = vec![Value::NIL, Value::NIL];
                Ok(Value::NIL)
            }
        });
        self.def_builtin("EXPORT", |vm, args| {
            let syms_arg = args.first().copied().unwrap_or(Value::NIL);
            let pkg_id = vm.resolve_opt_package(args.get(1), syms_arg)?;
            let sym_ids = vm.collect_symbol_ids(syms_arg)?;
            for sym_id in sym_ids {
                let s_name = vm.heap.symbols.name(sym_id).to_string();
                if !vm
                    .heap
                    .symbols
                    .find_symbol_with_status(pkg_id, &s_name)
                    .is_some_and(|(found, _)| found == sym_id)
                {
                    vm.signal_continuable_package_error(
                        &format!("Symbol {s_name} is not accessible in package"),
                        Value::from_symbol_raw(sym_id.0),
                    )?;
                    vm.heap.symbols.import_in(pkg_id, sym_id);
                }
                for used_by in vm.heap.symbols.package_used_by_list(pkg_id) {
                    if let Some((existing, _)) =
                        vm.heap.symbols.find_symbol_with_status(used_by, &s_name)
                        && existing != sym_id
                        && !vm
                            .heap
                            .symbols
                            .package_shadowing_symbols(used_by)
                            .contains(&existing)
                    {
                        vm.signal_continuable_package_error(
                            &format!("Exporting {s_name} causes name conflict in using package"),
                            Value::from_symbol_raw(sym_id.0),
                        )?;
                    }
                }
                vm.heap.symbols.export(pkg_id, sym_id);
            }
            Ok(Value::T)
        });
        self.def_builtin("IMPORT", |vm, args| {
            let syms_arg = args.first().copied().unwrap_or(Value::NIL);
            let pkg_id = vm.resolve_opt_package(args.get(1), syms_arg)?;
            let sym_ids = vm.collect_symbol_ids(syms_arg)?;
            for sym_id in sym_ids {
                let s_name = vm.heap.symbols.name(sym_id).to_string();
                if let Some((existing, _)) = vm.heap.symbols.find_symbol_with_status(pkg_id, &s_name)
                    && existing != sym_id
                {
                    vm.signal_continuable_package_error(
                        &format!("Symbol {s_name} conflicts with existing symbol in package"),
                        Value::from_symbol_raw(sym_id.0),
                    )?;
                }
                vm.heap.symbols.import_in(pkg_id, sym_id);
            }
            Ok(Value::T)
        });
        self.def_builtin("SHADOW", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SHADOW requires 1 or 2 args",
                    Value::NIL,
                ));
            }
            let syms_arg = args[0];
            let pkg_id = vm.resolve_opt_package(args.get(1), syms_arg)?;
            let names = vm.collect_designator_names(syms_arg)?;
            for name in names {
                vm.heap.symbols.shadow_in(pkg_id, &name);
            }
            Ok(Value::T)
        });
        self.def_builtin("SHADOWING-IMPORT", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SHADOWING-IMPORT requires 1 or 2 args",
                    Value::NIL,
                ));
            }
            let syms_arg = args[0];
            let pkg_id = vm.resolve_opt_package(args.get(1), syms_arg)?;
            let sym_ids = vm.collect_symbol_ids(syms_arg)?;
            for sym_id in sym_ids {
                vm.heap.symbols.shadowing_import_in(pkg_id, sym_id);
            }
            Ok(Value::T)
        });
        self.def_builtin("UNINTERN", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "UNINTERN requires 1 or 2 args",
                    Value::NIL,
                ));
            }
            let sym_arg = args[0];
            let sym_raw = sym_arg.as_symbol_raw().ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "UNINTERN requires a SYMBOL", sym_arg)
            })?;
            let pkg_id = vm.resolve_opt_package(args.get(1), sym_arg)?;
            let sym_id = SymbolId(sym_raw);
            let s_name = vm.heap.symbols.name(sym_id).to_string();
            let mut inherited: Vec<SymbolId> = Vec::new();
            for &used in vm.heap.symbols.package_use_list(pkg_id) {
                if let Some((found, status)) = vm.heap.symbols.find_symbol_with_status(used, &s_name)
                    && status == rucl_core::SymbolStatus::External
                    && !inherited.contains(&found)
                {
                    inherited.push(found);
                }
            }
            if inherited.len() > 1 {
                vm.signal_continuable_package_error(
                    &format!("Uninterning {s_name} causes name conflict among used packages"),
                    sym_arg,
                )?;
            }
            let removed = vm.heap.symbols.unintern(pkg_id, sym_id);
            Ok(if removed { Value::T } else { Value::NIL })
        });
        self.def_builtin("UNEXPORT", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "UNEXPORT requires 1 or 2 args",
                    Value::NIL,
                ));
            }
            let syms_arg = args[0];
            let pkg_id = vm.resolve_opt_package(args.get(1), syms_arg)?;
            let sym_ids = vm.collect_symbol_ids(syms_arg)?;
            for sym_id in sym_ids {
                let s_name = vm.heap.symbols.name(sym_id).to_string();
                if !vm
                    .heap
                    .symbols
                    .find_symbol_with_status(pkg_id, &s_name)
                    .is_some_and(|(found, _)| found == sym_id)
                {
                    return Err(vm.make_error(
                        "PACKAGE-ERROR",
                        &format!("Symbol {s_name} is not accessible in package in UNEXPORT"),
                        Value::from_symbol_raw(sym_id.0),
                    ));
                }
                vm.heap.symbols.unexport(pkg_id, sym_id);
            }
            Ok(Value::T)
        });
        self.def_builtin("STRING", |vm, args| {
            let x = args.first().copied().unwrap_or(Value::NIL);
            if vm.is_real_str(x) && vm.heap.vector_dimensions(x).is_none_or(|d| d.len() == 1) {
                return Ok(x);
            }
            if let Some(sym_raw) = x.as_symbol_raw() {
                let name = vm.heap.symbols.name(SymbolId(sym_raw)).to_string();
                return Ok(vm.heap.alloc_str(&name));
            }
            if let Some(ch) = x.as_char() {
                return Ok(vm.heap.alloc_mutable_string(ch.to_string()));
            }
            Err(vm.make_error(
                "TYPE-ERROR",
                "STRING expects string, symbol, or character",
                x,
            ))
        });
        self.def_builtin("BIT-VECTOR-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "BIT-VECTOR-P requires 1 argument",
                    Value::NIL,
                ));
            }
            let v = args[0];
            let ok = v.as_vector().is_some_and(|(sub, _)| sub == 5)
                && vm.heap.vector_dimensions(v).is_none_or(|d| d.len() == 1);
            Ok(if ok { Value::T } else { Value::NIL })
        });
        self.def_builtin("SIMPLE-BIT-VECTOR-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SIMPLE-BIT-VECTOR-P requires 1 argument",
                    Value::NIL,
                ));
            }
            let v = args[0];
            let ok = v.as_vector().is_some_and(|(sub, _)| {
                sub == 5
                    && vm.heap.vector_dimensions(v).is_none_or(|d| d.len() == 1)
                    && vm.heap.vector_fill_pointer(v).is_none()
                    && !vm.heap.vector_adjustable(v)
            });
            Ok(if ok { Value::T } else { Value::NIL })
        });
        let read_bit_fn: crate::BuiltinFn = |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "BIT/SBIT requires a bit-array",
                    Value::NIL,
                ));
            }
            let bv = args[0];
            let Some((5, v_idx)) = bv.as_vector() else {
                return Err(vm.make_error("TYPE-ERROR", "Expected BIT-ARRAY", bv));
            };
            let flat = if args.len() == 2 && vm.heap.vector_dimensions(bv).is_none() {
                let idx = args[1]
                    .as_fixnum()
                    .filter(|&n| n >= 0)
                    .ok_or_else(|| {
                        vm.make_error("TYPE-ERROR", "Expected non-negative bit index", args[1])
                    })? as usize;
                let total = vm.heap.vector_total_size(bv).unwrap_or(0);
                if idx >= total {
                    return Err(vm.make_error("INDEX-ERROR", "Bit index out of bounds", args[1]));
                }
                idx
            } else {
                let mut subscripts = Vec::with_capacity(args.len().saturating_sub(1));
                for &sv in &args[1..] {
                    let s = sv.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                        vm.make_error("TYPE-ERROR", "Expected non-negative fixnum subscript", sv)
                    })? as usize;
                    subscripts.push(s);
                }
                vm.heap
                    .compute_row_major_index(bv, &subscripts)
                    .map_err(|m| vm.make_error("ERROR", &m, bv))?
            };
            let rucl_core::SpecializedVector::U8(bits) = &vm.heap.vectors[v_idx as usize] else {
                return Ok(Value::from_fixnum(0));
            };
            Ok(Value::from_fixnum(i64::from(bits[flat])))
        };
        self.def_builtin("BIT", read_bit_fn);
        self.def_builtin("SBIT", read_bit_fn);
        self.def_builtin("ARRAY-IN-BOUNDS-P", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ARRAY-IN-BOUNDS-P requires an array",
                    Value::NIL,
                ));
            }
            let arr = args[0];
            let Some(total) = vm.heap.vector_total_size(arr) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected an ARRAY", arr));
            };
            let dims: Vec<usize> = vm
                .heap
                .vector_dimensions(arr)
                .map_or_else(|| vec![total], <[usize]>::to_vec);
            if args.len() - 1 != dims.len() {
                return Err(vm.make_error(
                    "ERROR",
                    "Wrong number of subscripts for ARRAY-IN-BOUNDS-P",
                    arr,
                ));
            }
            let mut in_bounds = true;
            for (&sv, &dim) in args[1..].iter().zip(&dims) {
                if let Some(n) = sv.as_fixnum() {
                    if n < 0 || (n as usize) >= dim {
                        in_bounds = false;
                    }
                } else if vm.heap.get_bigint(sv).is_some() {
                    in_bounds = false;
                } else {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "ARRAY-IN-BOUNDS-P subscript must be an integer",
                        sv,
                    ));
                }
            }
            Ok(if in_bounds { Value::T } else { Value::NIL })
        });
        self.def_builtin("BIT-AND", |vm, args| vm.eval_bit_binary(args, |a, b| a & b));
        self.def_builtin("BIT-IOR", |vm, args| vm.eval_bit_binary(args, |a, b| a | b));
        self.def_builtin("BIT-XOR", |vm, args| vm.eval_bit_binary(args, |a, b| a ^ b));
        self.def_builtin("BIT-EQV", |vm, args| {
            vm.eval_bit_binary(args, |a, b| (!(a ^ b)) & 1)
        });
        self.def_builtin("BIT-NAND", |vm, args| {
            vm.eval_bit_binary(args, |a, b| (!(a & b)) & 1)
        });
        self.def_builtin("BIT-NOR", |vm, args| {
            vm.eval_bit_binary(args, |a, b| (!(a | b)) & 1)
        });
        self.def_builtin("BIT-ANDC1", |vm, args| {
            vm.eval_bit_binary(args, |a, b| ((!a) & b) & 1)
        });
        self.def_builtin("BIT-ANDC2", |vm, args| {
            vm.eval_bit_binary(args, |a, b| (a & (!b)) & 1)
        });
        self.def_builtin("BIT-ORC1", |vm, args| {
            vm.eval_bit_binary(args, |a, b| ((!a) | b) & 1)
        });
        self.def_builtin("BIT-ORC2", |vm, args| {
            vm.eval_bit_binary(args, |a, b| (a | (!b)) & 1)
        });
        self.def_builtin("BIT-NOT", Vm::eval_bit_not);
        self.def_builtin("GET", |vm, args| {
            if args.len() < 2 || args.len() > 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "GET requires 2 or 3 arguments", Value::NIL));
            }
            let Some(sr) = args[0].as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "GET expects SYMBOL", args[0]));
            };
            let sym = SymbolId(sr);
            let indicator = args[1];
            let default_val = args.get(2).copied().unwrap_or(Value::NIL);
            let plist = vm.heap.symbols.get(sym).plist;
            let items = vm.heap.list_to_vec(plist).unwrap_or_default();
            for pair in items.chunks(2) {
                if pair.len() == 2 && pair[0] == indicator {
                    return Ok(pair[1]);
                }
            }
            Ok(default_val)
        });
        self.def_builtin("GETF", |vm, args| {
            if args.len() < 2 || args.len() > 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "GETF requires 2 or 3 arguments", Value::NIL));
            }
            let indicator = args[1];
            let default_val = args.get(2).copied().unwrap_or(Value::NIL);
            let mut cur = args[0];
            while !cur.is_nil() {
                let Some(c1) = cur.as_cons() else {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "GETF plist must be a proper list",
                        args[0],
                    ));
                };
                let key = vm.heap.conses.car(c1);
                let tail1 = vm.heap.conses.cdr(c1);
                let Some(c2) = tail1.as_cons() else {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "GETF plist must have an even number of elements",
                        args[0],
                    ));
                };
                let val = vm.heap.conses.car(c2);
                if key == indicator {
                    return Ok(val);
                }
                cur = vm.heap.conses.cdr(c2);
            }
            Ok(default_val)
        });
        self.def_builtin("READ-LINE", |vm, args| {
            let stream_val = args.first().copied().unwrap_or(Value::NIL);
            let eof_error_p = !args.get(1).is_some_and(|v| v.is_nil());
            let eof_value = args.get(2).copied().unwrap_or(Value::NIL);
            let target = vm.resolve_stream_target(stream_val, false);
            let err_stream = if stream_val.is_nil() || stream_val == Value::T {
                target
            } else {
                stream_val
            };
            if target.as_instance().is_some() {
                if vm.is_fd_stream(target) {
                    return match vm.fd_stream_read_line(target)? {
                        Some((line, missing_nl)) => {
                            let lv = vm.heap.alloc_str(&line);
                            let nl_v = if missing_nl { Value::T } else { Value::NIL };
                            vm.multiple_values = vec![lv, nl_v];
                            Ok(lv)
                        }
                        None if eof_error_p => {
                            Err(vm.make_error("END-OF-FILE", "End of file in READ-LINE", err_stream))
                        }
                        None => {
                            vm.multiple_values = vec![eof_value, Value::T];
                            Ok(eof_value)
                        }
                    };
                }
                if vm.is_gray_stream(target) {
                    return match vm.gray_read_line(target)? {
                        Some((line, missing_nl)) => {
                            let lv = vm.heap.alloc_str(&line);
                            let nl_v = if missing_nl { Value::T } else { Value::NIL };
                            vm.multiple_values = vec![lv, nl_v];
                            Ok(lv)
                        }
                        None if eof_error_p => {
                            Err(vm.make_error("END-OF-FILE", "End of file in READ-LINE", err_stream))
                        }
                        None => {
                            vm.multiple_values = vec![eof_value, Value::T];
                            Ok(eof_value)
                        }
                    };
                }
            }
            if vm.stream_compound_kind(stream_val) == Some("CONCATENATED") {
                let mut accum = String::new();
                let mut got_any = false;
                let mut found_nl = false;
                while let Some(s_idx) = vm.resolve_input_stream_idx(stream_val)? {
                    if let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx] {
                        if buf.is_empty() {
                            break;
                        }
                        got_any = true;
                        if let Some((l, r)) = buf.split_once('\n') {
                            accum.push_str(l.strip_suffix('\r').unwrap_or(l));
                            *buf = r.to_string();
                            found_nl = true;
                            break;
                        }
                        accum.push_str(&std::mem::take(buf));
                    } else {
                        break;
                    }
                }
                if got_any {
                    let missing_nl = if found_nl { Value::NIL } else { Value::T };
                    vm.echo_str_for_stream(stream_val, &accum);
                    if found_nl {
                        vm.echo_str_for_stream(stream_val, "\n");
                    }
                    let line_val = vm.heap.alloc_str(&accum);
                    vm.multiple_values = vec![line_val, missing_nl];
                    return Ok(line_val);
                }
            } else if let Some(s_idx) = vm.resolve_input_stream_idx(stream_val)?
                && let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx]
            {
                if buf.is_empty() {
                    if eof_error_p {
                        return Err(vm.make_error(
                            "END-OF-FILE",
                            "End of file in READ-LINE",
                            err_stream,
                        ));
                    }
                    vm.multiple_values = vec![eof_value, Value::T];
                    return Ok(eof_value);
                }
                let (line, missing_nl) = match buf.split_once('\n') {
                    Some((l, r)) => {
                        let line_s = l.strip_suffix('\r').unwrap_or(l).to_string();
                        *buf = r.to_string();
                        (line_s, Value::NIL)
                    }
                    None => (std::mem::take(buf), Value::T),
                };
                vm.echo_str_for_stream(stream_val, &line);
                if missing_nl.is_nil() {
                    vm.echo_str_for_stream(stream_val, "\n");
                }
                let line_val = vm.heap.alloc_str(&line);
                vm.multiple_values = vec![line_val, missing_nl];
                return Ok(line_val);
            }
            if eof_error_p {
                Err(vm.make_error("END-OF-FILE", "End of file in READ-LINE", err_stream))
            } else {
                vm.multiple_values = vec![eof_value, Value::T];
                Ok(eof_value)
            }
        });
        self.parse_integer_builtin_idx = self.builtins.len() as u32;
        self.def_builtin("PARSE-INTEGER", |vm, args| {
            if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PARSE-INTEGER requires a string and keyword pairs",
                    Value::NIL,
                ));
            }
            let mut start: Option<usize> = None;
            let mut end_arg: Option<Option<usize>> = None;
            let mut radix: Option<u32> = None;
            let mut junk_allowed: Option<bool> = None;
            let mut needs_kw_validate = false;
            for pair in args[1..].as_chunks::<2>().0 {
                let Some(sr) = pair[0].as_symbol_raw() else {
                    needs_kw_validate = true;
                    break;
                };
                let sym = SymbolId(sr);
                if !vm.heap.symbols.is_keyword(sym) {
                    needs_kw_validate = true;
                    break;
                }
                match vm.heap.symbols.name(sym) {
                    "START" => {
                        if start.is_none() {
                            start = Some(pair[1].as_fixnum().unwrap_or(0).max(0) as usize);
                        }
                    }
                    "END" => {
                        if end_arg.is_none() {
                            end_arg = Some(if pair[1].is_nil() {
                                None
                            } else {
                                Some(pair[1].as_fixnum().unwrap_or(i64::MAX).max(0) as usize)
                            });
                        }
                    }
                    "RADIX" => {
                        if radix.is_none() {
                            radix = Some(pair[1].as_fixnum().unwrap_or(10).clamp(2, 36) as u32);
                        }
                    }
                    "JUNK-ALLOWED" => {
                        if junk_allowed.is_none() {
                            junk_allowed = Some(!pair[1].is_nil());
                        }
                    }
                    _ => {
                        needs_kw_validate = true;
                    }
                }
            }
            if needs_kw_validate {
                vm.validate_keyword_args(&args[1..], &["START", "END", "RADIX", "JUNK-ALLOWED"])?;
            }
            let start = start.unwrap_or(0);
            let end_arg = end_arg.flatten();
            let radix = radix.unwrap_or(10);
            let junk_allowed = junk_allowed.unwrap_or(false);

            let not_displaced = vm.heap.vector_meta.is_empty()
                || args[0].as_vector().is_none_or(|(_, idx)| {
                    vm.heap
                        .vector_meta
                        .get(&idx)
                        .is_none_or(|m| m.displaced_to.is_none())
                });
            if not_displaced
                && let Some(ascii_res) =
                    vm.heap
                        .with_str(args[0], |s| -> Option<(Option<i64>, bool, usize)> {
                            if !s.is_ascii() {
                                return None;
                            }
                            let b = s.as_bytes();
                            let end = end_arg.unwrap_or(b.len()).min(b.len());
                            let mut idx = start.min(end);
                            while idx < end && b[idx].is_ascii_whitespace() {
                                idx += 1;
                            }
                            let mut neg = false;
                            if idx < end {
                                if b[idx] == b'-' {
                                    neg = true;
                                    idx += 1;
                                } else if b[idx] == b'+' {
                                    idx += 1;
                                }
                            }
                            let digit_start = idx;
                            let mut acc: i128 = 0;
                            let mut fits_i64 = true;
                            if radix == 10 {
                                let max_mag = Value::MOST_POSITIVE_FIXNUM + i64::from(neg);
                                let mut acc64: i64 = 0;
                                while idx < end {
                                    let d = b[idx].wrapping_sub(b'0');
                                    if d >= 10 {
                                        break;
                                    }
                                    if fits_i64 {
                                        if acc64 <= (max_mag - i64::from(d)) / 10 {
                                            acc64 = acc64 * 10 + i64::from(d);
                                        } else {
                                            fits_i64 = false;
                                        }
                                    }
                                    idx += 1;
                                }
                                acc = i128::from(acc64);
                            } else {
                                while idx < end {
                                    let Some(d) = (b[idx] as char).to_digit(radix) else {
                                        break;
                                    };
                                    if fits_i64 {
                                        if let Some(next) = acc
                                            .checked_mul(i128::from(radix))
                                            .and_then(|v| v.checked_add(i128::from(d)))
                                            && next
                                                <= i128::from(Value::MOST_POSITIVE_FIXNUM)
                                                    + i128::from(neg)
                                        {
                                            acc = next;
                                        } else {
                                            fits_i64 = false;
                                        }
                                    }
                                    idx += 1;
                                }
                            }
                            let had_digits = idx > digit_start;
                            let mut after = idx;
                            if !junk_allowed {
                                while after < end && b[after].is_ascii_whitespace() {
                                    after += 1;
                                }
                                if !had_digits || after < end {
                                    return Some((None, false, usize::MAX));
                                }
                            }
                            if !had_digits {
                                return Some((None, false, idx));
                            }
                            let ret_pos = if junk_allowed { idx } else { after };
                            if fits_i64 {
                                let signed = if neg { -acc } else { acc } as i64;
                                return Some((Some(signed), false, ret_pos));
                            }
                            Some((None, true, ret_pos))
                        })
            {
                let (fix_opt, overflowed, ret_pos) =
                    ascii_res.unwrap_or((None, false, usize::MAX - 1));
                if ret_pos == usize::MAX {
                    return Err(vm.make_error("PARSE-ERROR", "Invalid integer syntax", args[0]));
                }
                if ret_pos != usize::MAX - 1 && !overflowed {
                    if let Some(n) = fix_opt {
                        let val = Value::from_fixnum(n);
                        let pos_val = Value::from_fixnum(ret_pos as i64);
                        vm.multiple_values.clear();
                        vm.multiple_values.push(val);
                        vm.multiple_values.push(pos_val);
                        return Ok(val);
                    }
                    let pos_val = Value::from_fixnum(ret_pos as i64);
                    vm.multiple_values.clear();
                    vm.multiple_values.push(Value::NIL);
                    vm.multiple_values.push(pos_val);
                    return Ok(Value::NIL);
                }
            }

            let s = vm
                .heap
                .get_str(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected STRING", args[0]))?;
            let chars: Vec<char> = s.chars().collect();
            let end = end_arg.unwrap_or(chars.len()).min(chars.len());
            let mut idx = start.min(end);
            while idx < end && chars[idx].is_whitespace() {
                idx += 1;
            }
            let mut neg = false;
            if idx < end {
                if chars[idx] == '-' {
                    neg = true;
                    idx += 1;
                } else if chars[idx] == '+' {
                    idx += 1;
                }
            }
            let digit_start = idx;
            while idx < end && chars[idx].is_digit(radix) {
                idx += 1;
            }
            let had_digits = idx > digit_start;
            let mut after = idx;
            if !junk_allowed {
                while after < end && chars[after].is_whitespace() {
                    after += 1;
                }
                if !had_digits || after < end {
                    return Err(vm.make_error("PARSE-ERROR", "Invalid integer syntax", args[0]));
                }
            }
            if !had_digits {
                let pos_val = Value::from_fixnum(idx as i64);
                vm.multiple_values.clear();
                vm.multiple_values.push(Value::NIL);
                vm.multiple_values.push(pos_val);
                return Ok(Value::NIL);
            }
            let digit_slice: String = chars[digit_start..idx].iter().collect();
            let parsed = BigInt::from_str_radix(&digit_slice, radix)
                .ok_or_else(|| vm.make_error("PARSE-ERROR", "Invalid integer syntax", args[0]))?;
            let num = if neg { parsed.neg() } else { parsed };
            let val = vm.heap.alloc_bigint(num);
            let pos_val = Value::from_fixnum(if junk_allowed { idx } else { after } as i64);
            vm.multiple_values.clear();
            vm.multiple_values.push(val);
            vm.multiple_values.push(pos_val);
            Ok(val)
        });
        self.def_builtin("RANDOM", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "RANDOM requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let limit = args[0];
            let rs_sym_val = vm.heap.symbols.intern_cl("RANDOM-STATE");
            let star_rs_val = vm.heap.symbols.intern_cl("*RANDOM-STATE*");
            let star_rs_sym = SymbolId(star_rs_val.as_symbol_raw().unwrap_or(0));
            let state_obj = if let Some(&s) = args.get(1) {
                if !vm.check_typep(s, rs_sym_val)? {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "RANDOM state must be a RANDOM-STATE",
                        s,
                    ));
                }
                s
            } else {
                let cur = vm.heap.symbols.val(star_rs_sym);
                if cur.is_nil() || !vm.check_typep(cur, rs_sym_val)? {
                    let cid = vm
                        .class_by_name
                        .get(&SymbolId(rs_sym_val.as_symbol_raw().unwrap_or(0)))
                        .copied();
                    if let Some(cid) = cid {
                        let inst = vm
                            .heap
                            .alloc_instance(cid, vec![Value::from_fixnum(0x1234_5678_9ABC_DEF0)]);
                        vm.heap.symbols.set_val(star_rs_sym, inst);
                        inst
                    } else {
                        Value::NIL
                    }
                } else {
                    cur
                }
            };
            fn draw_u64(vm: &mut Vm, state_obj: Value) -> u64 {
                if !state_obj.is_nil()
                    && let Some(seed_val) = vm.heap.instance_slot(state_obj, 0)
                {
                    let mut x = (seed_val.as_fixnum().unwrap_or(1) as u64).max(1);
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    let masked = (x & 0x0FFF_FFFF_FFFF_FFFF) as i64;
                    vm.heap
                        .set_instance_slot(state_obj, 0, Value::from_fixnum(masked.max(1)));
                    return x;
                }
                next_random_u64()
            }
            if let Some(lim) = vm.heap.get_bigint(limit) {
                if !lim.is_positive() {
                    return Err(vm.make_error("TYPE-ERROR", "RANDOM limit must be > 0", limit));
                }
                if let Some(lim64) = lim.to_i64().map(|x| x as u64) {
                    let r = draw_u64(vm, state_obj) % lim64;
                    return Ok(vm.heap.alloc_int(i128::from(r)));
                }
                let bits = lim.bit_length();
                loop {
                    let mut cand = BigInt::ZERO;
                    let words = bits.div_ceil(64);
                    for w in 0..words {
                        let mut r = draw_u64(vm, state_obj);
                        if w + 1 == words && bits % 64 != 0 {
                            r &= (1_u64 << (bits % 64)) - 1;
                        }
                        let part = BigInt::from_u64(r).shl_bits(w * 64);
                        cand = cand.bitor(&part);
                    }
                    if cand < lim {
                        return Ok(vm.heap.alloc_bigint(cand));
                    }
                }
            }
            let f = vm.num_to_f64(limit)?;
            if f <= 0.0 || !f.is_finite() {
                return Err(vm.make_error("TYPE-ERROR", "RANDOM limit must be > 0", limit));
            }
            let u = ((draw_u64(vm, state_obj) >> 11) as f64) / ((1_u64 << 53) as f64);
            let res = u * f;
            if limit.as_f32().is_some() {
                Ok(Value::from_f32(res as f32))
            } else {
                Ok(vm.heap.alloc_f64(res))
            }
        });
        self.def_builtin("MAKE-RANDOM-STATE", |vm, args| {
            if args.len() > 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-RANDOM-STATE takes at most 1 argument",
                    Value::NIL,
                ));
            }
            let rs_sym = vm.heap.symbols.intern_cl("RANDOM-STATE");
            let star_rs_sym = SymbolId(
                vm.heap
                    .symbols
                    .intern_cl("*RANDOM-STATE*")
                    .as_symbol_raw()
                    .unwrap_or(0),
            );
            let cid = vm
                .class_by_name
                .get(&SymbolId(rs_sym.as_symbol_raw().unwrap_or(0)))
                .copied();
            let seed = match args.first().copied() {
                Some(Value::T) => std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(1, |d| (d.as_nanos() & 0x0FFF_FFFF_FFFF_FFFF) as i64)
                    .max(1),
                None | Some(Value::NIL) => {
                    let mut cur = vm.heap.symbols.val(star_rs_sym);
                    if (cur.is_nil() || !vm.check_typep(cur, rs_sym)?)
                        && let Some(c) = cid
                    {
                        cur = vm
                            .heap
                            .alloc_instance(c, vec![Value::from_fixnum(0x1234_5678_9ABC_DEF0)]);
                        vm.heap.symbols.set_val(star_rs_sym, cur);
                    }
                    vm.heap
                        .instance_slot(cur, 0)
                        .and_then(Value::as_fixnum)
                        .unwrap_or(0x1234_5678_9ABC_DEF0)
                }
                Some(arg) => {
                    if !vm.check_typep(arg, rs_sym)? {
                        return Err(vm.make_error(
                            "TYPE-ERROR",
                            "MAKE-RANDOM-STATE expects NIL, T, or a RANDOM-STATE",
                            arg,
                        ));
                    }
                    vm.heap
                        .instance_slot(arg, 0)
                        .and_then(Value::as_fixnum)
                        .unwrap_or(0x1234_5678_9ABC_DEF0)
                }
            };
            if let Some(c) = cid {
                return Ok(vm.heap.alloc_instance(c, vec![Value::from_fixnum(seed)]));
            }
            Ok(Value::T)
        });
        self.def_builtin("RANDOM-STATE-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "RANDOM-STATE-P requires 1 argument",
                    Value::NIL,
                ));
            }
            let rs_sym = vm.heap.symbols.intern_cl("RANDOM-STATE");
            Ok(if vm.check_typep(args[0], rs_sym)? {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("ROUND", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ROUND requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let a_val = args[0];
            let b_val = args.get(1).copied().unwrap_or(Value::from_fixnum(1));
            if let (Some((n1, d1)), Some((n2, d2))) = (
                vm.heap.get_rational_big(a_val),
                vm.heap.get_rational_big(b_val),
            ) {
                let num = n1.mul(&d2);
                let den = d1.mul(&n2);
                let Some((mut q, rem)) = num.div_rem(&den) else {
                    return Err(vm.make_error("DIVISION-BY-ZERO", "Division by zero", b_val));
                };
                // Banker's round to nearest even integer: compare 2*|rem| vs |den|.
                let two_r = rem.abs().shl_bits(1);
                let d_abs = den.abs();
                let round_away = match two_r.cmp(&d_abs) {
                    std::cmp::Ordering::Greater => true,
                    std::cmp::Ordering::Equal => q.is_odd(),
                    std::cmp::Ordering::Less => false,
                };
                if round_away {
                    if num.is_negative() == den.is_negative() {
                        q = q.add(&BigInt::one());
                    } else {
                        q = q.sub(&BigInt::one());
                    }
                }
                let r_num = num.sub(&q.mul(&den));
                let r_den = d1.mul(&d2);
                let qv = vm.heap.alloc_bigint(q);
                let rv = vm
                    .heap
                    .alloc_ratio_big(r_num, r_den)
                    .map_err(|m| vm.make_error("DIVISION-BY-ZERO", &m, b_val))?;
                vm.multiple_values = vec![qv, rv];
                return Ok(qv);
            }
            let x = vm.num_to_f64(a_val)?;
            let d = vm.num_to_f64(b_val)?;
            let q = (x / d).round_ties_even();
            let r = x - q * d;
            let qv = vm.heap.alloc_int(q as i128);
            let rv = if vm.heap.get_double_f64(a_val).is_some()
                || vm.heap.get_double_f64(b_val).is_some()
            {
                vm.heap.alloc_f64(r)
            } else {
                Value::from_f32(r as f32)
            };
            vm.multiple_values = vec![qv, rv];
            Ok(qv)
        });
        self.def_builtin("INTEGER-DECODE-FLOAT", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "INTEGER-DECODE-FLOAT requires 1 argument",
                    Value::NIL,
                ));
            }
            let v = args[0];
            if let Some(f) = v.as_f32() {
                let bits = f.to_bits();
                let sign = if (bits >> 31) != 0 { -1_i64 } else { 1_i64 };
                let exp_bits = ((bits >> 23) & 0xFF) as i64;
                let frac = i64::from(bits & 0x7F_FFFF);
                let (sig, exp) = if exp_bits == 0 {
                    if frac == 0 {
                        (0_i64, 0_i64)
                    } else {
                        (frac, -149_i64)
                    }
                } else {
                    (frac | (1_i64 << 23), exp_bits - 150)
                };
                let sv = Value::from_fixnum(sig);
                let ev = Value::from_fixnum(exp);
                let sg = Value::from_fixnum(sign);
                vm.multiple_values = vec![sv, ev, sg];
                return Ok(sv);
            }
            if let Some(d) = vm.heap.get_double_f64(v) {
                let bits = d.to_bits();
                let sign = if (bits >> 63) != 0 { -1_i64 } else { 1_i64 };
                let exp_bits = ((bits >> 52) & 0x7FF) as i64;
                let frac = (bits & 0x000F_FFFF_FFFF_FFFF) as i64;
                let (sig, exp) = if exp_bits == 0 {
                    if frac == 0 {
                        (0_i64, 0_i64)
                    } else {
                        (frac, -1074_i64)
                    }
                } else {
                    (frac | (1_i64 << 52), exp_bits - 1075)
                };
                let sv = Value::from_fixnum(sig);
                let ev = Value::from_fixnum(exp);
                let sg = Value::from_fixnum(sign);
                vm.multiple_values = vec![sv, ev, sg];
                return Ok(sv);
            }
            Err(vm.make_error("TYPE-ERROR", "INTEGER-DECODE-FLOAT expects a FLOAT", v))
        });
        self.def_builtin("FLOAT-RADIX", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FLOAT-RADIX requires 1 argument",
                    Value::NIL,
                ));
            }
            let v = args[0];
            if v.as_f32().is_some() || vm.heap.get_double_f64(v).is_some() {
                Ok(Value::from_fixnum(2))
            } else {
                Err(vm.make_error("TYPE-ERROR", "FLOAT-RADIX expects a FLOAT", v))
            }
        });
        self.def_builtin("FLOAT-DIGITS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FLOAT-DIGITS requires 1 argument",
                    Value::NIL,
                ));
            }
            let v = args[0];
            if v.as_f32().is_some() {
                Ok(Value::from_fixnum(24))
            } else if vm.heap.get_double_f64(v).is_some() {
                Ok(Value::from_fixnum(53))
            } else {
                Err(vm.make_error("TYPE-ERROR", "FLOAT-DIGITS expects a FLOAT", v))
            }
        });
        self.def_builtin("FLOAT-PRECISION", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FLOAT-PRECISION requires 1 argument",
                    Value::NIL,
                ));
            }
            let v = args[0];
            if let Some(f) = v.as_f32() {
                let bits = f.to_bits();
                let exp_bits = (bits >> 23) & 0xFF;
                let frac = bits & 0x7F_FFFF;
                let prec = if exp_bits == 0 {
                    if frac == 0 {
                        0
                    } else {
                        i64::from(32 - frac.leading_zeros())
                    }
                } else {
                    24
                };
                return Ok(Value::from_fixnum(prec));
            }
            if let Some(d) = vm.heap.get_double_f64(v) {
                let bits = d.to_bits();
                let exp_bits = (bits >> 52) & 0x7FF;
                let frac = bits & 0x000F_FFFF_FFFF_FFFF;
                let prec = if exp_bits == 0 {
                    if frac == 0 {
                        0
                    } else {
                        i64::from(64 - frac.leading_zeros())
                    }
                } else {
                    53
                };
                return Ok(Value::from_fixnum(prec));
            }
            Err(vm.make_error("TYPE-ERROR", "FLOAT-PRECISION expects a FLOAT", v))
        });
        self.def_builtin("FLOAT-SIGN", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FLOAT-SIGN requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let neg = if let Some(f1) = args[0].as_f32() {
                f1.is_sign_negative()
            } else if let Some(d1) = vm.heap.get_double_f64(args[0]) {
                d1.is_sign_negative()
            } else {
                return Err(vm.make_error("TYPE-ERROR", "FLOAT-SIGN expects a FLOAT", args[0]));
            };
            if let Some(&f2v) = args.get(1) {
                if let Some(f2) = f2v.as_f32() {
                    let mag = f2.abs();
                    return Ok(Value::from_f32(if neg { -mag } else { mag }));
                }
                if let Some(d2) = vm.heap.get_double_f64(f2v) {
                    let mag = d2.abs();
                    return Ok(vm.heap.alloc_f64(if neg { -mag } else { mag }));
                }
                return Err(vm.make_error("TYPE-ERROR", "FLOAT-SIGN expects a FLOAT", f2v));
            }
            if args[0].as_f32().is_some() {
                Ok(Value::from_f32(if neg { -1.0_f32 } else { 1.0_f32 }))
            } else {
                Ok(vm.heap.alloc_f64(if neg { -1.0_f64 } else { 1.0_f64 }))
            }
        });
        self.def_builtin("DECODE-FLOAT", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "DECODE-FLOAT requires 1 argument",
                    Value::NIL,
                ));
            }
            let v = args[0];
            if let Some(f) = v.as_f32() {
                let sign = Value::from_f32(if f.is_sign_negative() { -1.0_f32 } else { 1.0_f32 });
                if f == 0.0_f32 {
                    let z = Value::from_f32(0.0_f32);
                    let e = Value::from_fixnum(0);
                    vm.multiple_values = vec![z, e, sign];
                    return Ok(z);
                }
                let abs_f = f.abs();
                let bits = abs_f.to_bits();
                let exp_bits = ((bits >> 23) & 0xFF) as i32;
                let (sig, exp) = if exp_bits == 0 {
                    // Subnormal: normalize by multiplying by 2^24
                    let scaled = abs_f * (1u32 << 24) as f32;
                    let sbits = scaled.to_bits();
                    let sexp = ((sbits >> 23) & 0xFF) as i32 - 126 - 24;
                    let sig_bits = (sbits & 0x007F_FFFF) | (126u32 << 23);
                    (f32::from_bits(sig_bits), i64::from(sexp))
                } else {
                    let sig_bits = (bits & 0x007F_FFFF) | (126u32 << 23);
                    (f32::from_bits(sig_bits), i64::from(exp_bits - 126))
                };
                let sv = Value::from_f32(sig);
                let ev = Value::from_fixnum(exp);
                vm.multiple_values = vec![sv, ev, sign];
                return Ok(sv);
            }
            if let Some(d) = vm.heap.get_double_f64(v) {
                let sign = vm
                    .heap
                    .alloc_f64(if d.is_sign_negative() { -1.0_f64 } else { 1.0_f64 });
                if d == 0.0_f64 {
                    let z = vm.heap.alloc_f64(0.0_f64);
                    let e = Value::from_fixnum(0);
                    vm.multiple_values = vec![z, e, sign];
                    return Ok(z);
                }
                let abs_d = d.abs();
                let bits = abs_d.to_bits();
                let exp_bits = ((bits >> 52) & 0x7FF) as i32;
                let (sig, exp) = if exp_bits == 0 {
                    let scaled = abs_d * (1u64 << 54) as f64;
                    let sbits = scaled.to_bits();
                    let sexp = ((sbits >> 52) & 0x7FF) as i32 - 1022 - 54;
                    let sig_bits = (sbits & 0x000F_FFFF_FFFF_FFFF) | (1022u64 << 52);
                    (f64::from_bits(sig_bits), i64::from(sexp))
                } else {
                    let sig_bits = (bits & 0x000F_FFFF_FFFF_FFFF) | (1022u64 << 52);
                    (f64::from_bits(sig_bits), i64::from(exp_bits - 1022))
                };
                let sv = vm.heap.alloc_f64(sig);
                let ev = Value::from_fixnum(exp);
                vm.multiple_values = vec![sv, ev, sign];
                return Ok(sv);
            }
            Err(vm.make_error("TYPE-ERROR", "DECODE-FLOAT expects a FLOAT", v))
        });
        self.def_builtin("SCALE-FLOAT", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SCALE-FLOAT requires 2 arguments",
                    Value::NIL,
                ));
            }
            let Some(k) = args[1].as_fixnum() else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "SCALE-FLOAT expects an integer scale factor",
                    args[1],
                ));
            };
            if let Some(f) = args[0].as_f32() {
                let res = f * (2.0_f64).powi(k.clamp(-2000, 2000) as i32) as f32;
                return Ok(Value::from_f32(res));
            }
            if let Some(d) = vm.heap.get_double_f64(args[0]) {
                let res = d * (2.0_f64).powi(k.clamp(-2000, 2000) as i32);
                return Ok(vm.heap.alloc_f64(res));
            }
            Err(vm.make_error("TYPE-ERROR", "SCALE-FLOAT expects a FLOAT", args[0]))
        });
        self.def_builtin("RATIONAL", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "RATIONAL requires 1 argument",
                    Value::NIL,
                ));
            }
            let v = args[0];
            if v.as_fixnum().is_some()
                || vm.heap.get_bigint(v).is_some()
                || vm.heap.get_ratio_big(v).is_some()
            {
                return Ok(v);
            }
            let decoded: Option<(i64, i64, i64)> = if let Some(f) = v.as_f32() {
                if !f.is_finite() {
                    return Err(vm.make_error(
                        "ARITHMETIC-ERROR",
                        "Cannot convert non-finite float to rational",
                        v,
                    ));
                }
                let bits = f.to_bits();
                let sign = if (bits >> 31) != 0 { -1_i64 } else { 1_i64 };
                let exp_bits = ((bits >> 23) & 0xFF) as i64;
                let frac = i64::from(bits & 0x7F_FFFF);
                let (sig, exp) = if exp_bits == 0 {
                    if frac == 0 {
                        (0_i64, 0_i64)
                    } else {
                        (frac, -149_i64)
                    }
                } else {
                    (frac | (1_i64 << 23), exp_bits - 150)
                };
                Some((sig, exp, sign))
            } else if let Some(d) = vm.heap.get_double_f64(v) {
                if !d.is_finite() {
                    return Err(vm.make_error(
                        "ARITHMETIC-ERROR",
                        "Cannot convert non-finite float to rational",
                        v,
                    ));
                }
                let bits = d.to_bits();
                let sign = if (bits >> 63) != 0 { -1_i64 } else { 1_i64 };
                let exp_bits = ((bits >> 52) & 0x7FF) as i64;
                let frac = (bits & 0x000F_FFFF_FFFF_FFFF) as i64;
                let (sig, exp) = if exp_bits == 0 {
                    if frac == 0 {
                        (0_i64, 0_i64)
                    } else {
                        (frac, -1074_i64)
                    }
                } else {
                    (frac | (1_i64 << 52), exp_bits - 1075)
                };
                Some((sig, exp, sign))
            } else {
                None
            };
            let Some((sig, exp, sign)) = decoded else {
                return Err(vm.make_error("TYPE-ERROR", "RATIONAL expects a REAL", v));
            };
            if sig == 0 {
                return Ok(Value::from_fixnum(0));
            }
            let signed_sig = rucl_core::BigInt::from_i64(sig * sign);
            if exp >= 0 {
                let factor = rucl_core::BigInt::from_i64(2).pow_u32(exp as u32);
                let num = signed_sig.mul(&factor);
                Ok(vm.heap.alloc_bigint(num))
            } else {
                let den = rucl_core::BigInt::from_i64(2).pow_u32((-exp) as u32);
                vm.heap
                    .alloc_ratio_big(signed_sig, den)
                    .map_err(|m| vm.make_error("ARITHMETIC-ERROR", &m, v))
            }
        });
        // Trigonometric, Hyperbolic, Bitwise, Complex, and Float-Rounding Math Builtins
        self.def_builtin("TAN", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "TAN requires 1 argument", Value::NIL));
            }
            let (a, b, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx {
                return Ok(vm.alloc_float_prec(a.tan(), is_double));
            }
            let sr = a.sin() * b.cosh();
            let si = a.cos() * b.sinh();
            let cr = a.cos() * b.cosh();
            let ci = -a.sin() * b.sinh();
            let denom = cr * cr + ci * ci;
            Ok(vm.alloc_complex_prec((sr * cr + si * ci) / denom, (si * cr - sr * ci) / denom, is_double))
        });
        self.def_builtin("ASIN", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ASIN requires 1 argument", Value::NIL));
            }
            let (re, im, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx && (-1.0..=1.0).contains(&re) {
                return Ok(vm.alloc_float_prec(re.asin(), is_double));
            }
            // asin(z) = -i * log(i*z + sqrt(1 - z^2))
            let sq_re = 1.0 - (re * re - im * im);
            let sq_im = -2.0 * re * im;
            let rad = sq_re.hypot(sq_im);
            let (sr, si) = if sq_re >= 0.0 {
                let ur = f64::midpoint(rad, sq_re).sqrt();
                let ui = if ur == 0.0 { 0.0 } else { sq_im / (2.0 * ur) };
                (ur, ui)
            } else {
                let ui = f64::midpoint(rad, -sq_re).sqrt().copysign(sq_im);
                let ur = if ui == 0.0 { 0.0 } else { sq_im / (2.0 * ui) };
                (ur, ui)
            };
            let wr = sr - im;
            let wi = si + re;
            let lr = wr.hypot(wi).ln();
            let li = wi.atan2(wr);
            Ok(vm.alloc_complex_prec(li, -lr, is_double))
        });
        self.def_builtin("ACOS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ACOS requires 1 argument", Value::NIL));
            }
            let (re, im, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx && (-1.0..=1.0).contains(&re) {
                return Ok(vm.alloc_float_prec(re.acos(), is_double));
            }
            // acos(z) = pi/2 - asin(z)
            let sq_re = 1.0 - (re * re - im * im);
            let sq_im = -2.0 * re * im;
            let rad = sq_re.hypot(sq_im);
            let (sr, si) = if sq_re >= 0.0 {
                let ur = f64::midpoint(rad, sq_re).sqrt();
                let ui = if ur == 0.0 { 0.0 } else { sq_im / (2.0 * ur) };
                (ur, ui)
            } else {
                let ui = f64::midpoint(rad, -sq_re).sqrt().copysign(sq_im);
                let ur = if ui == 0.0 { 0.0 } else { sq_im / (2.0 * ui) };
                (ur, ui)
            };
            let wr = sr - im;
            let wi = si + re;
            let lr = wr.hypot(wi).ln();
            let li = wi.atan2(wr);
            Ok(vm.alloc_complex_prec(std::f64::consts::FRAC_PI_2 - li, lr, is_double))
        });
        self.def_builtin("SINH", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SINH requires 1 argument", Value::NIL));
            }
            let (a, b, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx {
                return Ok(vm.alloc_float_prec(a.sinh(), is_double));
            }
            Ok(vm.alloc_complex_prec(a.sinh() * b.cos(), a.cosh() * b.sin(), is_double))
        });
        self.def_builtin("COSH", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "COSH requires 1 argument", Value::NIL));
            }
            let (a, b, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx {
                return Ok(vm.alloc_float_prec(a.cosh(), is_double));
            }
            Ok(vm.alloc_complex_prec(a.cosh() * b.cos(), a.sinh() * b.sin(), is_double))
        });
        self.def_builtin("TANH", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "TANH requires 1 argument", Value::NIL));
            }
            let (a, b, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx {
                return Ok(vm.alloc_float_prec(a.tanh(), is_double));
            }
            let sr = a.sinh() * b.cos();
            let si = a.cosh() * b.sin();
            let cr = a.cosh() * b.cos();
            let ci = a.sinh() * b.sin();
            let denom = cr * cr + ci * ci;
            Ok(vm.alloc_complex_prec((sr * cr + si * ci) / denom, (si * cr - sr * ci) / denom, is_double))
        });
        self.def_builtin("ASINH", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ASINH requires 1 argument", Value::NIL));
            }
            let (re, im, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx {
                return Ok(vm.alloc_float_prec(re.asinh(), is_double));
            }
            if re == 0.0 && im == 0.0 {
                return Ok(vm.alloc_complex_prec(0.0, 0.0, is_double));
            }
            // asinh(z) = -i * asin(i * z); use sign symmetry on real part for numerical stability
            let sign = if re < 0.0 { -1.0 } else { 1.0 };
            let ar = re * sign;
            let ai = im * sign;
            let sq_r = ar * ar - ai * ai + 1.0;
            let sq_i = 2.0 * ar * ai;
            let rad = sq_r.hypot(sq_i);
            let sr = if sq_r >= 0.0 {
                f64::midpoint(rad, sq_r).sqrt()
            } else {
                let si_tmp = f64::midpoint(rad, -sq_r).sqrt();
                if si_tmp == 0.0 { 0.0 } else { sq_i.abs() / (2.0 * si_tmp) }
            };
            let si = if sq_r >= 0.0 {
                if sr == 0.0 { 0.0 } else { sq_i / (2.0 * sr) }
            } else {
                f64::midpoint(rad, -sq_r).sqrt().copysign(sq_i)
            };
            let wr = ar + sr;
            let wi = ai + si;
            Ok(vm.alloc_complex_prec(sign * wr.hypot(wi).ln(), sign * wi.atan2(wr), is_double))
        });
        self.def_builtin("ACOSH", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ACOSH requires 1 argument", Value::NIL));
            }
            let (re, im, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx && re >= 1.0 {
                return Ok(vm.alloc_float_prec(re.acosh(), is_double));
            }
            // acosh(z) = log(z + sqrt(z + 1) * sqrt(z - 1))
            fn c_sqrt(re_in: f64, im_in: f64) -> (f64, f64) {
                let rad = re_in.hypot(im_in);
                if re_in >= 0.0 {
                    let sr = f64::midpoint(rad, re_in).sqrt();
                    let si = if sr == 0.0 { 0.0 } else { im_in / (2.0 * sr) };
                    (sr, si)
                } else {
                    let si = f64::midpoint(rad, -re_in).sqrt().copysign(im_in);
                    let sr = if si == 0.0 { 0.0 } else { im_in / (2.0 * si) };
                    (sr, si)
                }
            }
            let (p_r, p_i) = c_sqrt(re + 1.0, im);
            let (m_r, m_i) = c_sqrt(re - 1.0, im);
            let wr = re + (p_r * m_r - p_i * m_i);
            let wi = im + (p_r * m_i + p_i * m_r);
            Ok(vm.alloc_complex_prec(wr.hypot(wi).ln(), wi.atan2(wr), is_double))
        });
        self.def_builtin("ATANH", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "ATANH requires 1 argument", Value::NIL));
            }
            let (re, im, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx && re > -1.0 && re < 1.0 {
                return Ok(vm.alloc_float_prec(re.atanh(), is_double));
            }
            if re == 0.0 && im == 0.0 && is_cx {
                return Ok(vm.alloc_complex_prec(0.0, 0.0, is_double));
            }
            // atanh(z) = 0.5 * (log(1 + z) - log(1 - z))
            let (a_r, a_i) = (1.0 + re, im);
            let (b_r, b_i) = (1.0 - re, -im);
            let lr = 0.5 * (a_r.hypot(a_i).ln() - b_r.hypot(b_i).ln());
            let li = 0.5 * (a_i.atan2(a_r) - b_i.atan2(b_r));
            Ok(vm.alloc_complex_prec(lr, li, is_double))
        });
        self.def_builtin("ATAN", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "ATAN requires 1 or 2 arguments", Value::NIL));
            }
            if args.len() == 2 {
                let y = vm.num_to_f64(args[0])?;
                let x = vm.num_to_f64(args[1])?;
                let is_double = vm.heap.get_double_f64(args[0]).is_some()
                    || vm.heap.get_double_f64(args[1]).is_some();
                return Ok(vm.alloc_float_prec(y.atan2(x), is_double));
            }
            let (re, im, is_cx, is_double) = vm.complex_parts_f64(args[0])?;
            if !is_cx {
                return Ok(vm.alloc_float_prec(re.atan(), is_double));
            }
            // atan(z) = (i/2) * (log(1 - i*z) - log(1 + i*z))
            let (a_r, a_i) = (1.0 + im, -re); // 1 - i*(re + i*im) = (1 + im) - i*re
            let (b_r, b_i) = (1.0 - im, re);  // 1 + i*(re + i*im) = (1 - im) + i*re
            let out_re = 0.5 * (b_i.atan2(b_r) - a_i.atan2(a_r));
            let out_im = 0.5 * (a_r.hypot(a_i).ln() - b_r.hypot(b_i).ln());
            Ok(vm.alloc_complex_prec(out_re, out_im, is_double))
        });
        self.def_builtin("SIGNUM", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "SIGNUM requires 1 argument", Value::NIL));
            }
            let v = args[0];
            if let Some(n) = vm.heap.get_bigint(v) {
                return Ok(Value::from_fixnum(i64::from(n.signum())));
            }
            if let Some((num, _)) = vm.heap.get_ratio_big(v) {
                return Ok(Value::from_fixnum(i64::from(num.signum())));
            }
            if let Some(f) = v.as_f32() {
                let s = if f == 0.0 { f } else if f > 0.0 { 1.0 } else { -1.0 };
                return Ok(Value::from_f32(s));
            }
            if let Some(d) = vm.heap.get_double_f64(v) {
                let s = if d == 0.0 { d } else if d > 0.0 { 1.0 } else { -1.0 };
                return Ok(vm.heap.alloc_f64(s));
            }
            if let Some((r, i)) = vm.heap.get_complex(v) {
                let rf = vm.num_to_f64(r)?;
                let if_ = vm.num_to_f64(i)?;
                let mag = rf.hypot(if_);
                if mag == 0.0 {
                    return Ok(v);
                }
                let is_double = vm.heap.get_double_f64(r).is_some()
                    || vm.heap.get_double_f64(i).is_some();
                let (nr, ni) = if is_double {
                    (vm.heap.alloc_f64(rf / mag), vm.heap.alloc_f64(if_ / mag))
                } else {
                    (
                        Value::from_f32((rf / mag) as f32),
                        Value::from_f32((if_ / mag) as f32),
                    )
                };
                return Ok(vm.heap.alloc_complex(nr, ni));
            }
            Err(vm.make_error("TYPE-ERROR", "SIGNUM expects a NUMBER", v))
        });
        self.def_builtin("PHASE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "PHASE requires 1 argument", Value::NIL));
            }
            let v = args[0];
            if let Some((r, i)) = vm.heap.get_complex(v) {
                let rf = vm.num_to_f64(r)?;
                let if_ = vm.num_to_f64(i)?;
                let is_double = vm.heap.get_double_f64(r).is_some()
                    || vm.heap.get_double_f64(i).is_some();
                let res = if_.atan2(rf);
                return Ok(if is_double {
                    vm.heap.alloc_f64(res)
                } else {
                    Value::from_f32(res as f32)
                });
            }
            let x = vm.num_to_f64(v)?;
            let is_double = vm.heap.get_double_f64(v).is_some();
            let res = if x < 0.0 || (x == 0.0 && x.is_sign_negative()) {
                std::f64::consts::PI
            } else {
                0.0
            };
            Ok(if is_double {
                vm.heap.alloc_f64(res)
            } else {
                Value::from_f32(res as f32)
            })
        });
        self.def_builtin("CIS", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error("PROGRAM-ERROR", "CIS requires 1 argument", Value::NIL));
            }
            let x = vm.num_to_f64(args[0])?;
            let is_double = vm.heap.get_double_f64(args[0]).is_some();
            let (re, im) = if is_double {
                (vm.heap.alloc_f64(x.cos()), vm.heap.alloc_f64(x.sin()))
            } else {
                (Value::from_f32(x.cos() as f32), Value::from_f32(x.sin() as f32))
            };
            Ok(vm.heap.alloc_complex(re, im))
        });
        self.def_builtin("UPGRADED-COMPLEX-PART-TYPE", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "UPGRADED-COMPLEX-PART-TYPE requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            Ok(vm.heap.symbols.intern_cl("REAL"))
        });
        self.def_builtin("LOGEQV", |vm, args| {
            let mut acc = BigInt::from_i64(-1);
            for &a in args {
                let n = vm.heap.get_bigint(a).ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "LOGEQV expects INTEGER", a)
                })?;
                acc = acc.bitxor(&n).bitnot();
            }
            Ok(vm.heap.alloc_bigint(acc))
        });
        self.def_builtin("LOGNAND", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOGNAND requires 2 arguments", Value::NIL));
            }
            let a = vm.heap.get_bigint(args[0]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGNAND expects INTEGER", args[0]))?;
            let b = vm.heap.get_bigint(args[1]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGNAND expects INTEGER", args[1]))?;
            Ok(vm.heap.alloc_bigint(a.bitand(&b).bitnot()))
        });
        self.def_builtin("LOGNOR", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOGNOR requires 2 arguments", Value::NIL));
            }
            let a = vm.heap.get_bigint(args[0]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGNOR expects INTEGER", args[0]))?;
            let b = vm.heap.get_bigint(args[1]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGNOR expects INTEGER", args[1]))?;
            Ok(vm.heap.alloc_bigint(a.bitor(&b).bitnot()))
        });
        self.def_builtin("LOGANDC1", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOGANDC1 requires 2 arguments", Value::NIL));
            }
            let a = vm.heap.get_bigint(args[0]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGANDC1 expects INTEGER", args[0]))?;
            let b = vm.heap.get_bigint(args[1]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGANDC1 expects INTEGER", args[1]))?;
            Ok(vm.heap.alloc_bigint(a.bitnot().bitand(&b)))
        });
        self.def_builtin("LOGANDC2", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOGANDC2 requires 2 arguments", Value::NIL));
            }
            let a = vm.heap.get_bigint(args[0]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGANDC2 expects INTEGER", args[0]))?;
            let b = vm.heap.get_bigint(args[1]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGANDC2 expects INTEGER", args[1]))?;
            Ok(vm.heap.alloc_bigint(a.bitand(&b.bitnot())))
        });
        self.def_builtin("LOGORC1", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOGORC1 requires 2 arguments", Value::NIL));
            }
            let a = vm.heap.get_bigint(args[0]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGORC1 expects INTEGER", args[0]))?;
            let b = vm.heap.get_bigint(args[1]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGORC1 expects INTEGER", args[1]))?;
            Ok(vm.heap.alloc_bigint(a.bitnot().bitor(&b)))
        });
        self.def_builtin("LOGORC2", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOGORC2 requires 2 arguments", Value::NIL));
            }
            let a = vm.heap.get_bigint(args[0]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGORC2 expects INTEGER", args[0]))?;
            let b = vm.heap.get_bigint(args[1]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGORC2 expects INTEGER", args[1]))?;
            Ok(vm.heap.alloc_bigint(a.bitor(&b.bitnot())))
        });
        self.def_builtin("LOGTEST", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "LOGTEST requires 2 arguments", Value::NIL));
            }
            let a = vm.heap.get_bigint(args[0]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGTEST expects INTEGER", args[0]))?;
            let b = vm.heap.get_bigint(args[1]).ok_or_else(|| vm.make_error("TYPE-ERROR", "LOGTEST expects INTEGER", args[1]))?;
            Ok(if !a.bitand(&b).is_zero() { Value::T } else { Value::NIL })
        });
        self.def_builtin("MASK-FIELD", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "MASK-FIELD requires 2 arguments", Value::NIL));
            }
            let (size, pos) = byte_spec_parts(vm, args[0]);
            let integer = vm.heap.get_bigint(args[1]).ok_or_else(|| vm.make_error("TYPE-ERROR", "MASK-FIELD expects INTEGER", args[1]))?;
            let mask = BigInt::one().shl_bits(size).sub(&BigInt::one()).shl_bits(pos);
            Ok(vm.heap.alloc_bigint(integer.bitand(&mask)))
        });
        self.def_builtin("DEPOSIT-FIELD", |vm, args| {
            if args.len() != 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "DEPOSIT-FIELD requires 3 arguments", Value::NIL));
            }
            let newbyte = vm.heap.get_bigint(args[0]).ok_or_else(|| vm.make_error("TYPE-ERROR", "DEPOSIT-FIELD expects INTEGER", args[0]))?;
            let (size, pos) = byte_spec_parts(vm, args[1]);
            let integer = vm.heap.get_bigint(args[2]).ok_or_else(|| vm.make_error("TYPE-ERROR", "DEPOSIT-FIELD expects INTEGER", args[2]))?;
            let mask = BigInt::one().shl_bits(size).sub(&BigInt::one()).shl_bits(pos);
            let res = integer.bitand(&mask.bitnot()).bitor(&newbyte.bitand(&mask));
            Ok(vm.heap.alloc_bigint(res))
        });
        self.def_builtin("FFLOOR", |vm, args| vm.eval_float_round(args, 0));
        self.def_builtin("FTRUNCATE", |vm, args| vm.eval_float_round(args, 1));
        self.def_builtin("FCEILING", |vm, args| vm.eval_float_round(args, 2));
        self.def_builtin("FROUND", |vm, args| vm.eval_float_round(args, 3));
        self.equalp_builtin_idx = self.builtins.len() as u32;
        self.def_builtin("EQUALP", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "EQUALP requires 2 arguments", Value::NIL));
            }
            fn equalp_vals(vm: &Vm, a: Value, b: Value) -> bool {
                if a == b || vm.values_eql(a, b) {
                    return true;
                }
                if let (Some(ca), Some(cb)) = (a.as_cons(), b.as_cons()) {
                    return equalp_vals(vm, vm.heap.conses.car(ca), vm.heap.conses.car(cb))
                        && equalp_vals(vm, vm.heap.conses.cdr(ca), vm.heap.conses.cdr(cb));
                }
                if vm.is_real_str(a) && vm.is_real_str(b) {
                    return vm
                        .heap
                        .with_str(a, |sa| {
                            vm.heap
                                .with_str(b, |sb| sa.eq_ignore_ascii_case(sb))
                                .unwrap_or(false)
                        })
                        .unwrap_or(false);
                }
                if let (Some(ca), Some(cb)) = (a.as_char(), b.as_char()) {
                    return ca.eq_ignore_ascii_case(&cb);
                }
                if let (Some((ca, ia)), Some((cb, ib))) =
                    (vm.instance_class_and_idx(a), vm.instance_class_and_idx(b))
                    && ca == cb
                {
                    let is_struct = vm
                        .heap
                        .symbols
                        .find_in(vm.heap.symbols.cl_pkg, "STRUCTURE-OBJECT")
                        .and_then(|s| vm.class_by_name.get(&s).copied())
                        .is_some_and(|scid| {
                            vm.classes
                                .get(ca.0 as usize)
                                .is_some_and(|m| m.cpl.contains(&scid))
                        });
                    if (ca == vm.pathname_cid || ca == vm.logical_pathname_cid || is_struct)
                        && let (Some(sa), Some(sb)) = (
                            vm.heap.instances.get(ia as usize),
                            vm.heap.instances.get(ib as usize),
                        )
                    {
                        return sa.len() == sb.len()
                            && sa
                                .iter()
                                .zip(sb.iter())
                                .all(|(&va, &vb)| equalp_vals(vm, va, vb));
                    }
                    return false;
                }
                if let Ok(eq) = vm.numbers_equal_checked(a, b) {
                    return eq;
                }
                if let (Some((9, ht_a)), Some((9, ht_b))) = (a.as_vector(), b.as_vector()) {
                    let ta = &vm.heap.hash_tables[ht_a as usize];
                    let tb = &vm.heap.hash_tables[ht_b as usize];
                    if ta.test != tb.test || ta.len() != tb.len() {
                        return false;
                    }
                    return ta.iter().all(|(k, va)| {
                        vm.heap
                            .hash_table_get(ht_b as usize, k)
                            .is_some_and(|vb| equalp_vals(vm, va, vb))
                    });
                }
                if let (Some((5, idx_a)), Some((5, idx_b))) = (a.as_vector(), b.as_vector()) {
                    let len_a = vm.heap.vector_active_len(a).unwrap_or(0);
                    let len_b = vm.heap.vector_active_len(b).unwrap_or(0);
                    if len_a == len_b
                        && let (Some(SpecializedVector::U8(va)), Some(SpecializedVector::U8(vb))) =
                            (vm.heap.vectors.get(idx_a as usize), vm.heap.vectors.get(idx_b as usize))
                    {
                        return va.get(..len_a) == vb.get(..len_b);
                    }
                }
                fn seq_shape(vm: &Vm, v: Value) -> Option<(u8, u32, usize)> {
                    if vm.is_real_str(v) {
                        let len = vm.heap.with_str(v, |s| s.chars().count()).unwrap_or(0);
                        let (sub, idx) = v.as_vector().unwrap_or((4, u32::MAX));
                        return Some((sub, idx, len));
                    }
                    let (sub, idx) = v.as_vector()?;
                    if sub == 9 || vm.stream_compound_kind(v).is_some() {
                        return None;
                    }
                    let len = vm.heap.vector_active_len(v).unwrap_or(0);
                    Some((sub, idx, len))
                }
                if let (Some((sub_a, idx_a, len_a)), Some((sub_b, idx_b, len_b))) =
                    (seq_shape(vm, a), seq_shape(vm, b))
                {
                    let dims_a = vm.heap.vector_dimensions(a);
                    let dims_b = vm.heap.vector_dimensions(b);
                    let same_shape = match (dims_a, dims_b) {
                        (Some(da), Some(db)) => da == db,
                        (Some(da), None) => da == [len_b],
                        (None, Some(db)) => [len_a] == db,
                        (None, None) => len_a == len_b,
                    };
                    if same_shape && len_a == len_b {
                        #[derive(Copy, Clone)]
                        enum EqElem {
                            Val(Value),
                            Float(f64),
                        }
                        fn elem_at(vm: &Vm, v: Value, sub: u8, idx: u32, i: usize) -> Option<EqElem> {
                            if vm.is_real_str(v) {
                                return vm
                                    .heap
                                    .with_str(v, |s| s.chars().nth(i))
                                    .flatten()
                                    .map(|ch| EqElem::Val(Value::from_char(ch)));
                            }
                            match vm.heap.vectors.get(idx as usize)? {
                                SpecializedVector::General(items) => {
                                    items.get(i).copied().map(EqElem::Val)
                                }
                                SpecializedVector::GeneralSlice { .. } => vm
                                    .heap
                                    .vectors
                                    .general_at(idx as usize)
                                    .and_then(|s| s.get(i).copied())
                                    .map(EqElem::Val),
                                SpecializedVector::U8(items) => items.get(i).map(|&x| {
                                    let n = if sub == 5 { i64::from(x != 0) } else { i64::from(x) };
                                    EqElem::Val(Value::from_fixnum(n))
                                }),
                                SpecializedVector::I32(items) => {
                                    items.get(i).map(|&x| EqElem::Val(Value::from_fixnum(i64::from(x))))
                                }
                                SpecializedVector::F64(items) => items.get(i).copied().map(EqElem::Float),
                                SpecializedVector::String(s) => s
                                    .chars()
                                    .nth(i)
                                    .map(|ch| EqElem::Val(Value::from_char(ch))),
                                SpecializedVector::StringSlice {
                                    base_idx,
                                    start,
                                    len,
                                } => {
                                    let st = *start as usize;
                                    let en = st + (*len as usize);
                                    vm.heap.vectors[*base_idx as usize]
                                        .as_str()
                                        .unwrap_or("")[st..en]
                                        .chars()
                                        .nth(i)
                                        .map(|ch| EqElem::Val(Value::from_char(ch)))
                                }
                            }
                        }
                        return (0..len_a).all(|i| {
                            match (
                                elem_at(vm, a, sub_a, idx_a, i),
                                elem_at(vm, b, sub_b, idx_b, i),
                            ) {
                                (Some(EqElem::Val(va)), Some(EqElem::Val(vb))) => {
                                    equalp_vals(vm, va, vb)
                                }
                                (Some(EqElem::Float(fa)), Some(EqElem::Float(fb))) => fa == fb,
                                (Some(EqElem::Float(fa)), Some(EqElem::Val(vb))) => {
                                    vm.heap.get_real_f64(vb).is_some_and(|fb| fa == fb)
                                }
                                (Some(EqElem::Val(va)), Some(EqElem::Float(fb))) => {
                                    vm.heap.get_real_f64(va).is_some_and(|fa| fa == fb)
                                }
                                _ => false,
                            }
                        });
                    }
                    return false;
                }
                vm.heap.prin1(a).eq_ignore_ascii_case(&vm.heap.prin1(b))
            }
            Ok(if equalp_vals(vm, args[0], args[1]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("ELT", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error("PROGRAM-ERROR", "ELT requires 2 arguments", Value::NIL));
            }
            let seq = args[0];
            let idx = args[1].as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "Expected non-negative index", args[1])
            })? as usize;
            if seq.is_list() {
                let items = vm
                    .heap
                    .list_to_vec(seq)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, seq))?;
                items.get(idx).copied().ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "List index out of bounds in ELT", args[1])
                })
            } else if vm.heap.get_str(seq).is_some() {
                let active_len = vm.heap.vector_active_len(seq).unwrap_or(0);
                if idx >= active_len {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "String index out of bounds in ELT",
                        args[1],
                    ));
                }
                let ch = vm
                    .heap
                    .get_char_at(seq, idx)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
                Ok(Value::from_char(ch))
            } else if seq.as_vector().is_some()
                && !vm.is_stream_value(seq)
                && !vm.is_internal_rucl_struct(seq)
                && vm.heap.hash_table_id(seq).is_none()
            {
                let active_len = vm.heap.vector_active_len(seq).unwrap_or(0);
                if idx >= active_len {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Vector index out of bounds in ELT",
                        args[1],
                    ));
                }
                vm.read_array_elem(seq, args[1], args[1])
            } else {
                Err(vm.make_error("TYPE-ERROR", "Expected SEQUENCE", seq))
            }
        });
        self.def_builtin("ACONS", |vm, args| {
            if args.len() != 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "ACONS requires 3 arguments", Value::NIL));
            }
            let pair = vm.heap.cons(args[0], args[1]);
            Ok(vm.heap.cons(pair, args[2]))
        });
        self.def_builtin("PAIRLIS", |vm, args| {
            if args.len() < 2 || args.len() > 3 {
                return Err(vm.make_error("PROGRAM-ERROR", "PAIRLIS requires 2 or 3 arguments", Value::NIL));
            }
            let keys = vm
                .heap
                .list_to_vec(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))?;
            let vals = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            let mut cur = args.get(2).copied().unwrap_or(Value::NIL);
            for (k, v) in keys.into_iter().zip(vals).rev() {
                let pair = vm.heap.cons(k, v);
                cur = vm.heap.cons(pair, cur);
            }
            Ok(cur)
        });
        self.def_builtin("MAKE-LIST", |vm, args| {
            let Some(&len_val) = args.first() else {
                return Err(vm.make_error("PROGRAM-ERROR", "MAKE-LIST requires at least 1 argument", Value::NIL));
            };
            let len = len_val.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "MAKE-LIST length must be a non-negative integer", len_val)
            })? as usize;
            vm.validate_keyword_args(&args[1..], &["INITIAL-ELEMENT"])?;
            let mut init_elem = Value::NIL;
            let mut seen_init = false;
            for pair in args[1..].as_chunks::<2>().0 {
                if !seen_init && vm.designator_str(pair[0]) == "INITIAL-ELEMENT" {
                    init_elem = pair[1];
                    seen_init = true;
                }
            }
            Ok(vm.heap.list(&vec![init_elem; len]))
        });
        self.def_builtin("GET-INTERNAL-REAL-TIME", |vm, _| {
            let us = vm.start_instant.elapsed().as_micros().max(1) as i64;
            Ok(Value::from_fixnum(us))
        });
        self.def_builtin("GET-INTERNAL-RUN-TIME", |vm, _| {
            let us = vm.start_instant.elapsed().as_micros().max(1) as i64;
            Ok(Value::from_fixnum(us))
        });
        self.def_builtin("GET-UNIVERSAL-TIME", |_, _| {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64)
                + 2_208_988_800;
            Ok(Value::from_fixnum(secs))
        });
        self.def_builtin("NCONC", |vm, args| {
            let mut result = Value::NIL;
            let mut last_cons: Option<rucl_core::ConsId> = None;
            for &a in args {
                if a.is_nil() {
                    continue;
                }
                let next_last = if a.as_cons().is_some() {
                    let mut cur = a;
                    let mut steps = 0usize;
                    let mut found = None;
                    while let Some(cid) = cur.as_cons() {
                        let next = vm.heap.conses.cdr(cid);
                        if !next.is_cons() {
                            found = Some(cid);
                            break;
                        }
                        cur = next;
                        steps += 1;
                        if steps > 10_000_000 {
                            return Err(vm.make_error(
                                "TYPE-ERROR",
                                "Circular list in NCONC",
                                a,
                            ));
                        }
                    }
                    found
                } else {
                    None
                };
                if let Some(prev) = last_cons {
                    vm.heap.conses.set_cdr(prev, a);
                } else {
                    result = a;
                }
                last_cons = next_last;
            }
            Ok(result)
        });
        self.def_builtin("LAST", |vm, args| {
            if args.is_empty() || args.len() > 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "LAST requires 1 or 2 arguments",
                    Value::NIL,
                ));
            }
            let list = args[0];
            if !list.is_list() {
                return Err(vm.make_error("TYPE-ERROR", "LAST expects a LIST", list));
            }
            if args.len() == 1 {
                return Ok(vm.list_last1(list));
            }
            let n = if let Some(k) = args[1].as_fixnum() {
                if k < 0 {
                    return Err(vm.make_error("TYPE-ERROR", "LAST count must be non-negative", args[1]));
                }
                k as usize
            } else if let Some(bi) = vm.heap.get_bigint(args[1]) {
                if bi.is_negative() {
                    return Err(vm.make_error("TYPE-ERROR", "LAST count must be non-negative", args[1]));
                }
                // Any positive bignum exceeds any finite list length.
                return Ok(list);
            } else {
                return Err(vm.make_error("TYPE-ERROR", "LAST count must be a non-negative integer", args[1]));
            };
            if !list.is_cons() {
                return Ok(list);
            }
            let mut ahead = list;
            for _ in 0..n {
                if let Some(cid) = ahead.as_cons() {
                    ahead = vm.heap.conses.cdr(cid);
                } else {
                    return Ok(list);
                }
            }
            let mut cur = list;
            while let Some(a_cid) = ahead.as_cons() {
                ahead = vm.heap.conses.cdr(a_cid);
                if let Some(c_cid) = cur.as_cons() {
                    cur = vm.heap.conses.cdr(c_cid);
                }
            }
            Ok(if n == 0 { ahead } else { cur })
        });
        self.def_builtin("NREVERSE", |vm, args| {
            vm.nreverse_value(args.first().copied().unwrap_or(Value::NIL))
        });
        self.def_builtin("COPY-LIST", |vm, args| {
            Ok(vm.copy_list_value(args.first().copied().unwrap_or(Value::NIL)))
        });

        // 5. Bootstrap Lisp implementations for CxR, Lists, Trees, Sets, Combinators & Macros
        let extra_boot = r#"
            (defun caar (x) (car (car x)))
            (defun cdar (x) (cdr (car x)))
            (defun caaar (x) (car (car (car x))))
            (defun caadr (x) (car (car (cdr x))))
            (defun cadar (x) (car (cdr (car x))))
            (defun cdaar (x) (cdr (car (car x))))
            (defun cdadr (x) (cdr (car (cdr x))))
            (defun cddar (x) (cdr (cdr (car x))))
            (defun cdddr (x) (cdr (cdr (cdr x))))
            (defun caaaar (x) (car (caaar x)))
            (defun caaadr (x) (car (caadr x)))
            (defun caadar (x) (car (cadar x)))
            (defun caaddr (x) (car (caddr x)))
            (defun cadaar (x) (car (cdaar x)))
            (defun cadadr (x) (car (cdadr x)))
            (defun caddar (x) (car (cddar x)))
            (defun cadddr (x) (car (cdddr x)))
            (defun cdaaar (x) (cdr (caaar x)))
            (defun cdaadr (x) (cdr (caadr x)))
            (defun cdadar (x) (cdr (cadar x)))
            (defun cdaddr (x) (cdr (caddr x)))
            (defun cddaar (x) (cdr (cdaar x)))
            (defun cddadr (x) (cdr (cdadr x)))
            (defun cdddar (x) (cdr (cddar x)))
            (defun cddddr (x) (cdr (cdddr x)))

            (defun fourth (x) (cadddr x))
            (defun fifth (x) (car (cddddr x)))
            (defun sixth (x) (cadr (cddddr x)))
            (defun seventh (x) (caddr (cddddr x)))
            (defun eighth (x) (cadddr (cddddr x)))
            (defun ninth (x) (car (cddddr (cddddr x))))
            (defun tenth (x) (cadr (cddddr (cddddr x))))

            (defun nthcdr (n list)
              (unless (and (integerp n) (>= n 0))
                (error 'type-error :datum n :expected-type '(integer 0)))
              (let ((cur list))
                (dotimes (i n cur)
                  (setq cur (cdr cur)))))

            (defun %cons-length (list)
              (let ((c 0) (cur list))
                (loop while (consp cur) do (incf c) (setq cur (cdr cur)))
                c))

            (defun butlast (list &optional (n 1))
              (unless (listp list)
                (error 'type-error :datum list :expected-type 'list))
              (unless (and (integerp n) (>= n 0))
                (error 'type-error :datum n :expected-type '(integer 0)))
              (let ((len (%cons-length list))
                    (acc nil)
                    (cur list))
                (dotimes (i (- len n) (nreverse acc))
                  (push (car cur) acc)
                  (setq cur (cdr cur)))))

            (defun copy-tree (tree)
              (if (consp tree)
                  (cons (copy-tree (car tree)) (copy-tree (cdr tree)))
                  tree))

            (defun tree-equal (a b &key (test #'eql) test-not)
              (if (and (consp a) (consp b))
                  (and (tree-equal (car a) (car b) :test test :test-not test-not)
                       (tree-equal (cdr a) (cdr b) :test test :test-not test-not))
                  (if (or (consp a) (consp b))
                      nil
                      (values (if (if test-not
                                      (not (funcall test-not a b))
                                      (funcall test a b))
                                  t
                                  nil)))))

            (defun subst (new old tree &key (test #'eql) test-not key)
              (labels ((hit-p (node)
                         (let ((probe (if key (funcall key node) node)))
                           (if test-not
                               (not (funcall test-not old probe))
                               (funcall test old probe))))
                       (walk (node)
                         (cond ((hit-p node) new)
                               ((consp node) (cons (walk (car node)) (walk (cdr node))))
                               (t node))))
                (walk tree)))

            (defun sublis (alist tree &key (test #'eql) test-not key)
              (labels ((find-pair (node)
                         (let ((probe (if key (funcall key node) node)))
                           (dolist (entry alist nil)
                             (when entry
                               (unless (consp entry)
                                 (error 'type-error :datum entry :expected-type 'cons))
                               (let ((hit (if test-not
                                              (not (funcall test-not probe (car entry)))
                                              (funcall test probe (car entry)))))
                                 (when hit (return entry)))))))
                       (walk (node)
                         (let ((hit (find-pair node)))
                           (cond (hit (cdr hit))
                                 ((consp node) (cons (walk (car node)) (walk (cdr node))))
                                 (t node)))))
                (walk tree)))

            (defun adjoin (item list &rest keys)
              (do ((c list (cdr c)))
                  ((atom c) (when c (error 'type-error :datum c :expected-type 'list))))
              (let* ((k-tail (member :key keys))
                     (probe (if (and k-tail (cadr k-tail))
                                (funcall (cadr k-tail) item)
                                item)))
                (if (apply #'member probe list keys)
                    list
                    (cons item list))))

            (defun %extract-key (keys)
              (let ((ktail (member :key keys)))
                (if (and ktail (cdr ktail)) (cadr ktail) nil)))

            ;; UNION, INTERSECTION, SET-DIFFERENCE, SUBSETP, and N* variants are native Rust builtins.

            (defun set-exclusive-or (list1 list2 &key key (test #'eql test-p) (test-not nil test-not-p))
              (declare (ignore test-p))
              (let ((acc nil))
                (dolist (x list1)
                  (let ((kx (if key (funcall key x) x)))
                    (unless (some (lambda (y)
                                    (let ((ky (if key (funcall key y) y)))
                                      (if test-not-p
                                          (not (funcall test-not kx ky))
                                          (funcall test kx ky))))
                                  list2)
                      (push x acc))))
                (dolist (y list2)
                  (let ((ky (if key (funcall key y) y)))
                    (unless (some (lambda (x)
                                    (let ((kx (if key (funcall key x) x)))
                                      (if test-not-p
                                          (not (funcall test-not kx ky))
                                          (funcall test kx ky))))
                                  list1)
                      (push y acc))))
                (nreverse acc)))

            (defun nset-exclusive-or (list1 list2 &rest keys)
              (apply #'set-exclusive-or list1 list2 keys))

            (defun nsubst (new old tree &rest keys) (apply #'subst new old tree keys))
            (defun subst-if (new pred tree &key key)
              (labels ((walk (node)
                         (let ((probe (if key (funcall key node) node)))
                           (cond ((funcall pred probe) new)
                                 ((consp node) (cons (walk (car node)) (walk (cdr node))))
                                 (t node)))))
                (walk tree)))
            (defun subst-if-not (new pred tree &key key)
              (subst-if new (lambda (x) (not (funcall pred x))) tree :key key))
            (defun nsubst-if (new pred tree &key key)
              (subst-if new pred tree :key key))
            (defun nsubst-if-not (new pred tree &key key)
              (subst-if-not new pred tree :key key))
            (defun nsublis (alist tree &rest keys)
              (apply #'sublis alist tree keys))

            (defun rassoc (item alist &key (test #'eql) test-not key)
              (dolist (entry alist nil)
                (when entry
                  (unless (consp entry)
                    (error 'type-error :datum entry :expected-type 'cons))
                  (let* ((raw (cdr entry))
                         (val (if key (funcall key raw) raw))
                         (ok (if test-not
                                 (not (funcall test-not item val))
                                 (funcall test item val))))
                    (when ok (return entry))))))

            (defun rassoc-if (pred alist &key key)
              (dolist (entry alist nil)
                (when entry
                  (unless (consp entry)
                    (error 'type-error :datum entry :expected-type 'cons))
                  (let ((val (if key (funcall key (cdr entry)) (cdr entry))))
                    (when (funcall pred val) (return entry))))))

            (defun rassoc-if-not (pred alist &key key)
              (rassoc-if (lambda (x) (not (funcall pred x))) alist :key key))

            (defun assoc-if (pred alist &key key)
              (dolist (entry alist nil)
                (when entry
                  (unless (consp entry)
                    (error 'type-error :datum entry :expected-type 'cons))
                  (let ((val (if key (funcall key (car entry)) (car entry))))
                    (when (funcall pred val) (return entry))))))

            (defun assoc-if-not (pred alist &key key)
              (assoc-if (lambda (x) (not (funcall pred x))) alist :key key))

            (defun member-if (pred list &key key)
              (do ((cur list (cdr cur)))
                  ((null cur) nil)
                (let ((val (if key (funcall key (car cur)) (car cur))))
                  (when (funcall pred val) (return cur)))))

            (defun member-if-not (pred list &key key)
              (member-if (lambda (x) (not (funcall pred x))) list :key key))

            (defun maplist (fn list &rest more-lists)
              (let ((lists (cons list more-lists))
                    (acc nil))
                (loop
                  (when (some #'null lists)
                    (return (nreverse acc)))
                  (push (apply fn lists) acc)
                  (setq lists (mapcar #'cdr lists)))))

            (defun mapl (fn list &rest more-lists)
              (let ((lists (cons list more-lists)))
                (loop
                  (when (some #'null lists)
                    (return list))
                  (apply fn lists)
                  (setq lists (mapcar #'cdr lists)))))

            (defun mapcon (fn list &rest more-lists)
              (apply #'nconc (apply #'maplist fn list more-lists)))

            (defun ldiff (list object)
              (unless (listp list)
                (error 'type-error :datum list :expected-type 'list))
              (do ((cur list (cdr cur))
                   (acc nil))
                  ((or (atom cur) (eql cur object))
                   (if (eql cur object)
                       (nreverse acc)
                       (nreconc acc cur)))
                (push (car cur) acc)))

            (defun tailp (object list)
              (unless (listp list)
                (error 'type-error :datum list :expected-type 'list))
              (do ((cur list (cdr cur)))
                  ((atom cur) (eql cur object))
                (when (eql cur object) (return t))))

            (defun get-properties (plist indicator-list)
              (do ((cur plist (cddr cur)))
                  ((null cur) (values nil nil nil))
                (when (member (car cur) indicator-list)
                  (return (values (car cur) (cadr cur) cur)))))

            (defun list-length (list)
              (unless (listp list)
                (error 'type-error :datum list :expected-type 'list))
              (do ((n 0 (+ n 2))
                   (fast list (cddr fast))
                   (slow list (cdr slow)))
                  (nil)
                (when (endp fast) (return n))
                (when (endp (cdr fast)) (return (+ n 1)))
                (when (and (eq fast slow) (> n 0)) (return nil))))

            (defun revappend (list tail)
              (unless (listp list)
                (error 'type-error :datum list :expected-type 'list))
              (let ((res tail))
                (dolist (x list res)
                  (push x res))))

            (defun nreconc (list tail)
              (revappend list tail))

            (defun copy-alist (alist)
              (unless (listp alist)
                (error 'type-error :datum alist :expected-type 'list))
              (mapcar (lambda (entry)
                        (if (consp entry) (cons (car entry) (cdr entry)) entry))
                      alist))

            (defun %remf-plist (plist indicator)
              (cond ((null plist) (values nil nil))
                    ((eq (car plist) indicator)
                     (values (cddr plist) t))
                    (t (do ((prev (cdr plist) (cddr prev))
                            (cur (cddr plist) (cddr cur)))
                           ((null cur) (values plist nil))
                         (when (eq (car cur) indicator)
                           (rplacd prev (cddr cur))
                           (return (values plist t)))))))

            (defmacro remf (place indicator &environment env)
              (multiple-value-bind (dummies vals newvals setter getter)
                  (get-setf-expansion place env)
                (let ((ind-var (gensym "IND"))
                      (new-plist (gensym "PLIST"))
                      (found (gensym "FOUND")))
                  `(let* (,@(mapcar #'list dummies vals)
                          (,ind-var ,indicator))
                     (multiple-value-bind (,new-plist ,found)
                         (%remf-plist ,getter ,ind-var)
                       (when ,found
                         (let ((,(car newvals) ,new-plist))
                           ,setter))
                       ,found)))))

            ;; NUNION/NINTERSECTION/NSET-DIFFERENCE are native Rust builtins.
            (defun nbutlast (list &optional (n 1))
              (unless (listp list)
                (error 'type-error :datum list :expected-type 'list))
              (unless (and (integerp n) (>= n 0))
                (error 'type-error :datum n :expected-type '(integer 0)))
              (let* ((len (%cons-length list))
                     (keep (- len n)))
                (if (<= keep 0)
                    nil
                    (let ((cur list))
                      (dotimes (i (1- keep))
                        (setq cur (cdr cur)))
                      (rplacd cur nil)
                      list))))

            (defun replace (seq1 seq2 &key (start1 0) end1 (start2 0) end2)
              (let* ((e1 (or end1 (length seq1)))
                     (e2 (or end2 (length seq2)))
                     (n (min (- e1 start1) (- e2 start2)))
                     (buf (make-array n)))
                (dotimes (i n)
                  (setf (aref buf i) (elt seq2 (+ start2 i))))
                (dotimes (i n seq1)
                  (setf (elt seq1 (+ start1 i)) (aref buf i)))))

            (defun complement (fn)
              (lambda (&rest args)
                (not (apply fn args))))

            (defmacro with-standard-io-syntax (&body body)
              `(let ((*package* (find-package :common-lisp-user))
                     (*print-array* t)
                     (*print-base* 10)
                     (*print-case* :upcase)
                     (*print-circle* nil)
                     (*print-escape* t)
                     (*print-gensym* t)
                     (*print-length* nil)
                     (*print-level* nil)
                     (*print-lines* nil)
                     (*print-miser-width* nil)
                     (*print-pprint-dispatch* (copy-pprint-dispatch nil))
                     (*print-pretty* nil)
                     (*print-radix* nil)
                     (*print-readably* t)
                     (*print-right-margin* nil)
                     (*read-base* 10)
                     (*read-default-float-format* 'single-float)
                     (*read-eval* t)
                     (*read-suppress* nil)
                     (*readtable* (copy-readtable nil)))
                 ,@body))

            (defmacro nth-value (n form)
              `(nth ,n (multiple-value-list ,form)))

            (defmacro push (item place)
              `(setf ,place (cons ,item ,place)))

            (defmacro pop (place)
              (let ((head (gensym "POP")))
                `(let ((,head (car ,place)))
                   (setf ,place (cdr ,place))
                   ,head)))

            (defmacro pushnew (item place &rest keys &environment env)
              (multiple-value-bind (dummies vals newvals setter getter)
                  (get-setf-expansion place env)
                (let ((item-var (gensym "ITEM")))
                  `(let* ((,item-var ,item)
                          ,@(mapcar #'list dummies vals))
                     (let ((,(car newvals) (adjoin ,item-var ,getter ,@keys)))
                       ,setter)))))

            (defmacro with-hash-table-iterator ((name hash-table) &body body)
              (let ((entries (gensym "HT-ENTRIES"))
                    (ht (gensym "HT"))
                    (pair (gensym "PAIR"))
                    (fn-var (gensym "HT-ITER")))
                `(let* ((,ht ,hash-table)
                        (,entries nil))
                   (maphash (lambda (ht-k ht-v) (push (cons ht-k ht-v) ,entries)) ,ht)
                   (setq ,entries (nreverse ,entries))
                   (flet ((,fn-var ()
                            (if (null ,entries)
                                nil
                                (let ((,pair (pop ,entries)))
                                  (values t (car ,pair) (cdr ,pair))))))
                     (macrolet ((,name () (list ',fn-var)))
                       ,@body)))))

            (defmacro with-package-iterator ((name package-list &rest symbol-types) &body body)
              (when (null symbol-types)
                (error 'program-error))
              (dolist (st symbol-types)
                (unless (member st '(:internal :external :inherited))
                  (error 'program-error)))
              (let ((pkgs-var (gensym "PKGS"))
                    (entries (gensym "PKG-ENTRIES"))
                    (p (gensym "P"))
                    (pkg (gensym "PKG"))
                    (s (gensym "S"))
                    (seen (gensym "SEEN"))
                    (found (gensym "FOUND"))
                    (status (gensym "STATUS"))
                    (entry (gensym "ENTRY"))
                    (iter-fn (gensym "PKG-ITER")))
                `(let ((,pkgs-var ,package-list)
                       (,entries nil))
                   (dolist (,p (if (listp ,pkgs-var) ,pkgs-var (list ,pkgs-var)))
                     (let ((,pkg (find-package ,p))
                           (,seen (make-hash-table :test 'eq)))
                       (unless ,pkg
                         (error 'package-error :package ,p))
                       (do-symbols (,s ,pkg)
                         (unless (gethash ,s ,seen)
                           (setf (gethash ,s ,seen) t)
                           (multiple-value-bind (,found ,status)
                               (find-symbol (symbol-name ,s) ,pkg)
                             (when (and (eq ,found ,s) (member ,status ',symbol-types))
                               (push (list ,s ,status ,pkg) ,entries)))))))
                   (setq ,entries (nreverse ,entries))
                   (let ((,iter-fn
                          (lambda ()
                            (if (null ,entries)
                                nil
                                (let ((,entry (pop ,entries)))
                                  (values t (car ,entry) (cadr ,entry) (caddr ,entry)))))))
                     (macrolet ((,name () `(funcall ,',iter-fn)))
                       ,@body)))))

            (defmacro ccase (keyplace &rest clauses)
              (let ((blk (gensym "CCASE-BLK"))
                    (retry (gensym "CCASE-RETRY"))
                    (val (gensym "CCASE-VAL"))
                    (new-val (gensym "CCASE-NEW"))
                    (all-keys nil)
                    (cond-clauses nil))
                (dolist (clause clauses)
                  (let* ((keys (car clause))
                         (body (cdr clause))
                         (test (if (listp keys)
                                   (progn
                                     (dolist (k keys) (push k all-keys))
                                     `(member ,val ',keys :test #'eql))
                                   (progn
                                     (push keys all-keys)
                                     `(eql ,val ',keys)))))
                    (push `(,test (return-from ,blk (progn ,@body))) cond-clauses)))
                (setq all-keys (nreverse all-keys))
                (setq cond-clauses (nreverse cond-clauses))
                `(block ,blk
                   (let ((,val ,keyplace))
                     (tagbody
                       ,retry
                       (cond ,@cond-clauses)
                       (restart-case
                           (error 'type-error
                                  :datum ,val
                                  :expected-type '(member ,@all-keys))
                         (store-value (,new-val)
                           :report (lambda (s)
                                     (format s "Supply a new value for ~S" ',keyplace))
                           (setf ,keyplace ,new-val)
                           (setq ,val ,new-val)
                           (go ,retry))))))))

            (defmacro ctypecase (keyplace &rest clauses)
              (let ((blk (gensym "CTYPECASE-BLK"))
                    (retry (gensym "CTYPECASE-RETRY"))
                    (val (gensym "CTYPECASE-VAL"))
                    (new-val (gensym "CTYPECASE-NEW"))
                    (all-types nil)
                    (cond-clauses nil))
                (dolist (clause clauses)
                  (let ((ty (car clause))
                        (body (cdr clause)))
                    (push ty all-types)
                    (push `((typep ,val ',ty) (return-from ,blk (progn ,@body))) cond-clauses)))
                (setq all-types (nreverse all-types))
                (setq cond-clauses (nreverse cond-clauses))
                `(block ,blk
                   (let ((,val ,keyplace))
                     (tagbody
                       ,retry
                       (cond ,@cond-clauses)
                       (restart-case
                           (error 'type-error
                                  :datum ,val
                                  :expected-type '(or ,@all-types))
                         (store-value (,new-val)
                           :report (lambda (s)
                                     (format s "Supply a new value for ~S" ',keyplace))
                           (setf ,keyplace ,new-val)
                           (setq ,val ,new-val)
                           (go ,retry))))))))

            (defun (setf aref) (new-val array &rest subscripts)
              (apply #'rucl::%set-aref new-val array subscripts))
            (defun (setf bit) (new-val bit-array &rest subscripts)
              (apply #'rucl::%set-aref new-val bit-array subscripts))
            (defun (setf sbit) (new-val bit-array &rest subscripts)
              (apply #'rucl::%set-aref new-val bit-array subscripts))

            (defun rationalize (x) (rational x))

            (defmacro return (&optional val)
              `(return-from nil ,val))

            (defmacro prog (vars &rest body)
              (let ((decls nil) (rest body))
                (loop while (and (consp rest) (consp (car rest)) (eq (caar rest) 'declare)) do
                  (push (car rest) decls)
                  (setq rest (cdr rest)))
                `(block nil (let ,vars ,@(nreverse decls) (tagbody ,@rest)))))

            (defmacro prog* (vars &rest body)
              (let ((decls nil) (rest body))
                (loop while (and (consp rest) (consp (car rest)) (eq (caar rest) 'declare)) do
                  (push (car rest) decls)
                  (setq rest (cdr rest)))
                `(block nil (let* ,vars ,@(nreverse decls) (tagbody ,@rest)))))

            (defmacro check-type (place typespec &optional string)
              (let ((val (gensym "VAL"))
                    (retry (gensym "RETRY"))
                    (new-val (gensym "NEWVAL")))
                `(block nil
                   (tagbody
                     ,retry
                     (let ((,val ,place))
                       (when (typep ,val ',typespec)
                         (return nil))
                       (restart-case
                           (error 'type-error :datum ,val :expected-type ',typespec)
                         (store-value (,new-val)
                           :report (lambda (s)
                                     (format s "Supply a new value for ~A"
                                             ,(or string `',place)))
                           (setf ,place ,new-val)
                           (go ,retry))))))))

            (defvar *method-combinations* (make-hash-table :test 'eq))
            (defmacro define-method-combination (name &rest args)
              (if (or (null args) (keywordp (car args)))
                  `(progn
                     (setf (gethash ',name *method-combinations*) ',args)
                     (rucl::%define-method-combination-short ',name ',args))
                  (let* ((ll (car args))
                         (group-specs (cadr args))
                         (rest-forms (cddr args))
                         (decls nil)
                         (args-ll nil)
                         (gf-var nil)
                         (body-forms nil))
                    (dolist (f rest-forms)
                      (cond
                        ((and (consp f) (eq (car f) 'declare))
                         (push f decls))
                        ((and (consp f) (eq (car f) ':arguments))
                         (setq args-ll (cdr f)))
                        ((and (consp f) (eq (car f) ':generic-function))
                         (setq gf-var (cadr f)))
                        (t (push f body-forms))))
                    (setq decls (nreverse decls)
                          body-forms (nreverse body-forms))
                    (let ((group-names (mapcar #'car group-specs))
                          (parsed-groups
                           (mapcar
                            #'(lambda (gs)
                                (let ((rest (cdr gs))
                                      (out-parts nil))
                                  (loop while rest do
                                    (let ((item (car rest)))
                                      (if (and (keywordp item) (cdr rest))
                                          (progn
                                            (push `',item out-parts)
                                            (if (eq item ':order)
                                                (push (cadr rest) out-parts)
                                                (push `',(cadr rest) out-parts))
                                            (setq rest (cddr rest)))
                                          (progn
                                            (push `',item out-parts)
                                            (setq rest (cdr rest))))))
                                  `(list ,@(nreverse out-parts))))
                            group-specs))
                          (arg-vars nil))
                      (when args-ll
                        (dolist (p args-ll)
                          (unless (member p '(&optional &rest &key &aux &allow-other-keys &whole &environment))
                            (cond
                              ((symbolp p) (push p arg-vars))
                              ((consp p)
                               (let ((v (if (consp (car p)) (cadar p) (car p))))
                                 (when (symbolp v) (push v arg-vars)))
                               (when (and (consp (cdr p)) (consp (cddr p)) (symbolp (caddr p)))
                                 (push (caddr p) arg-vars))))))
                        (setq arg-vars (nreverse arg-vars)))
                      (let ((lambda-params
                             (append group-names
                                     (when gf-var (list gf-var))
                                     ll))
                            (arg-bindings
                             (mapcar #'(lambda (v) `(,v ',v)) arg-vars)))
                        `(rucl::%define-method-combination-long
                          ',name
                          (list ,@parsed-groups)
                          ',args-ll
                          ',(not (null gf-var))
                          #'(lambda ,lambda-params
                              ,@decls
                              (let ,arg-bindings
                                ,@body-forms))))))))

            (defmacro with-open-stream ((var stream) &body body)
              `(let ((,var ,stream))
                 (unwind-protect (progn ,@body)
                   (close ,var))))

            (defmacro formatter (control-string)
              (let ((stream (gensym "STREAM"))
                    (args (gensym "ARGS")))
                `(lambda (,stream &rest ,args)
                   (rucl::%format-to-stream ,stream ,control-string ,args))))

            (defmacro with-accessors (slot-entries instance-form &body body)
              (let ((inst (gensym "INST")))
                `(let ((,inst ,instance-form))
                   (symbol-macrolet
                       ,(mapcar (lambda (entry)
                                  (list (car entry) (list (cadr entry) inst)))
                                slot-entries)
                     ,@body))))

            (defmacro time (form)
              (let ((t0 (gensym "T0"))
                    (vals (gensym "VALS")))
                `(let* ((,t0 (get-internal-real-time))
                        (,vals (multiple-value-list ,form)))
                   (format *trace-output* "~&Evaluation took ~,6F seconds of real time.~%"
                           (/ (- (get-internal-real-time) ,t0)
                              (float internal-time-units-per-second 1.0d0)))
                   (values-list ,vals))))

            (defmacro loop-finish () '(return nil))

            (defmacro pprint-logical-block (header &body body)
              (let ((stream-sym (car header))
                    (obj-form (cadr header))
                    (kw-args (cddr header))
                    (blk (gensym "PPBLK"))
                    (list-var (gensym "PPLIST"))
                    (strm-var (gensym "PPSTRM"))
                    (pfx-var (gensym "PPFX"))
                    (ppfx-var (gensym "PPPPFX"))
                    (sfx-var (gensym "PPSFX"))
                    (pp-act-var (gensym "PPACT"))
                    (cnt-var (gensym "PPCNT"))
                    (seen-var (gensym "PPSEEN"))
                    (init-nil-var (gensym "PPNIL")))
                (let ((prefix-form (getf kw-args :prefix :%omitted%))
                      (per-line-form (getf kw-args :per-line-prefix :%omitted%))
                      (suffix-form (getf kw-args :suffix :%omitted%))
                      (stream-expr (cond ((null stream-sym) '*standard-output*)
                                         ((eq stream-sym t) '*terminal-io*)
                                         (t stream-sym))))
                  `(let* ((,strm-var ,stream-expr)
                          (,list-var ,obj-form)
                          (,init-nil-var (null ,list-var))
                          (,pfx-var ,(if (eq prefix-form :%omitted%) nil `(let ((v ,prefix-form)) (if (stringp v) v (error 'type-error :datum v :expected-type 'string)))))
                          (,ppfx-var ,(if (eq per-line-form :%omitted%) nil `(let ((v ,per-line-form)) (if (stringp v) v (error 'type-error :datum v :expected-type 'string)))))
                          (,sfx-var ,(if (eq suffix-form :%omitted%) nil `(let ((v ,suffix-form)) (if (stringp v) v (error 'type-error :datum v :expected-type 'string)))))
                          (,cnt-var 0)
                          (,seen-var nil))
                     (if (not (listp ,list-var))
                         (progn (write ,list-var :stream ,strm-var) nil)
                         (let ((,pp-act-var (%pprint-begin-block ,strm-var ,pfx-var ,ppfx-var ,sfx-var ,list-var)))
                           (unless (eq ,pp-act-var :skip)
                             (unwind-protect
                                 (let ((*print-level* (if (integerp *print-level*)
                                                          (max 0 (1- *print-level*))
                                                          *print-level*)))
                                   (block ,blk
                                     (macrolet
                                         ((pprint-exit-if-list-exhausted ()
                                            ,(list 'quote (list 'when (list 'null list-var) (list 'return-from blk nil))))
                                          (pprint-pop ()
                                            ,(list 'quote
                                                   (list 'cond
                                                         (list (list 'and (list '> cnt-var 0) list-var (list 'not (list 'consp list-var)))
                                                               (list 'write-string ". " strm-var)
                                                               (list 'write list-var :stream strm-var)
                                                               (list 'return-from blk nil))
                                                         (list (list 'and (list 'not '*print-readably*) (list 'integerp '*print-length*) (list '>= cnt-var '*print-length*))
                                                               (list 'write-string "..." strm-var)
                                                               (list 'return-from blk nil))
                                                         (list (list 'and (list '> cnt-var 0) (list 'consp list-var) (list 'or (list '%pprint-cdr-shared-p list-var) (list 'member list-var seen-var :test '#'eq)))
                                                               (list 'write-string ". " strm-var)
                                                               (list 'write list-var :stream strm-var)
                                                               (list 'return-from blk nil))
                                                         (list (list 'and (list 'null list-var) (list 'not init-nil-var))
                                                               (list 'return-from blk nil))
                                                         (list t
                                                               (list 'incf cnt-var)
                                                               (list 'when (list 'consp list-var) (list 'push list-var seen-var))
                                                               (list 'prog1 (list 'car list-var)
                                                                     (list 'setq list-var (list 'cdr list-var))))))))
                                       ,@body)))
                               (%pprint-end-block ,pp-act-var ,strm-var ,sfx-var)))
                           nil))))))

            (defmacro print-unreadable-object ((object stream &key type identity) &body body)
              (let ((obj-var (gensym "OBJ"))
                    (strm-var (gensym "STRM"))
                    (type-var (gensym "TYPE"))
                    (id-var (gensym "ID")))
                `(let ((,obj-var ,object)
                       (,strm-var (let ((s ,stream))
                                    (cond ((null s) *standard-output*)
                                          ((eq s t) *terminal-io*)
                                          (t s))))
                       (,type-var ,type)
                       (,id-var ,identity))
                   (when *print-readably*
                     (error 'print-not-readable :object ,obj-var))
                   (write-char #\# ,strm-var)
                   (write-char #\< ,strm-var)
                   (when ,type-var
                     (princ (type-of ,obj-var) ,strm-var)
                     (write-char #\Space ,strm-var))
                   ,@body
                   (when ,id-var
                     (when ,(if body t `(not ,type-var))
                       (write-char #\Space ,strm-var))
                     (write-char #\{ ,strm-var)
                     (princ (sxhash ,obj-var) ,strm-var)
                     (write-char #\} ,strm-var))
                   (write-char #\> ,strm-var)
                   nil)))

            (defgeneric documentation (x doc-type))
            (defmethod documentation ((x t) (doc-type t))
              (rucl::%documentation x doc-type))
            (defgeneric (setf documentation) (new-value x doc-type))
            (defmethod (setf documentation) (new-value (x t) (doc-type t))
              (rucl::%set-documentation new-value x doc-type))

            (defgeneric make-instance (class &rest initargs))
            (defmethod make-instance ((class symbol) &rest initargs)
              (apply #'make-instance (find-class class) initargs))
            (defmethod make-instance ((class t) &rest initargs)
              (apply #'rucl::%make-instance class initargs))

            (defgeneric allocate-instance (class &rest initargs))
            (defmethod allocate-instance ((class symbol) &rest initargs)
              (apply #'allocate-instance (find-class class) initargs))
            (defmethod allocate-instance ((class t) &rest initargs)
              (apply #'rucl::%allocate-instance class initargs))

            (defgeneric initialize-instance (instance &rest initargs))
            (defmethod initialize-instance ((instance t) &rest initargs)
              (apply #'shared-initialize instance t initargs))

            (defgeneric reinitialize-instance (instance &rest initargs))
            (defmethod reinitialize-instance ((instance t) &rest initargs)
              (rucl::%validate-initargs instance initargs '(reinitialize-instance shared-initialize))
              (apply #'shared-initialize instance nil initargs))

            (defgeneric shared-initialize (instance slot-names &rest initargs))
            (defmethod shared-initialize ((instance t) slot-names &rest initargs)
              (apply #'rucl::%shared-initialize instance slot-names initargs))

            (defgeneric change-class (instance new-class &rest initargs))
            (defmethod change-class ((instance t) new-class &rest initargs)
              (let ((target-cls (if (symbolp new-class) (find-class new-class) new-class)))
                (rucl::%validate-initargs target-cls initargs '(update-instance-for-different-class shared-initialize)))
              (let ((previous (rucl::%change-class instance new-class)))
                (apply #'update-instance-for-different-class previous instance initargs)
                instance))

            (defgeneric update-instance-for-different-class (previous current &rest initargs))
            (defmethod update-instance-for-different-class ((previous t) (current t) &rest initargs)
              (apply #'shared-initialize current (rucl::%added-slot-names previous current) initargs))

            (defgeneric update-instance-for-redefined-class (instance added-slots discarded-slots property-list &rest initargs))
            (defmethod update-instance-for-redefined-class ((instance t) added discarded plist &rest initargs)
              (declare (ignore added discarded plist initargs))
              instance)

            (defgeneric make-instances-obsolete (class))
            (defmethod make-instances-obsolete ((class t))
              class)

            (defgeneric make-load-form (object &optional environment))
            (defmethod make-load-form ((object t) &optional environment)
              (declare (ignore environment))
              (error "No MAKE-LOAD-FORM method for ~S" object))

            (defgeneric print-object (object stream))
            (defmethod print-object ((object t) stream)
              (prin1 object stream)
              object)

            (defgeneric describe-object (object stream))
            (defmethod describe-object ((object t) stream)
              (format stream "~S~%" object)
              (values))

            (defgeneric slot-missing (class object slot-name operation &optional new-value))
            (defmethod slot-missing ((class t) object slot-name operation &optional new-value)
              (declare (ignore class new-value))
              (error "Missing slot ~S on ~S in ~S" slot-name object operation))

            (defgeneric slot-unbound (class instance slot-name))
            (defmethod slot-unbound ((class t) instance slot-name)
              (declare (ignore class))
              (error 'unbound-slot :name slot-name :instance instance))

            (defgeneric no-applicable-method (generic-function &rest function-arguments))
            (defmethod no-applicable-method ((generic-function t) &rest function-arguments)
              (error "No applicable method for ~S with ~S" generic-function function-arguments))

            (defgeneric no-next-method (generic-function method &rest args))
            (defmethod no-next-method ((generic-function t) method &rest args)
              (error "No next method for ~S method ~S with ~S" generic-function method args))

            (defgeneric find-method (generic-function method-qualifiers specializers &optional errorp))
            (defmethod find-method ((generic-function t) qualifiers specializers &optional (errorp t))
              (rucl::%find-method generic-function qualifiers specializers errorp))

            (defgeneric add-method (generic-function method))
            (defmethod add-method ((generic-function t) method)
              (rucl::%add-method generic-function method))

            (defgeneric remove-method (generic-function method))
            (defmethod remove-method ((generic-function t) method)
              (rucl::%remove-method generic-function method))

            (defgeneric compute-applicable-methods (generic-function function-arguments))
            (defmethod compute-applicable-methods ((generic-function t) function-arguments)
              (rucl::%compute-applicable-methods generic-function function-arguments))

            (defgeneric method-qualifiers (method))
            (defmethod method-qualifiers ((method t))
              (rucl::%method-qualifiers method))

            (defgeneric function-keywords (method))
            (defmethod function-keywords ((method t))
              (values nil nil))

            (defgeneric class-name (class))
            (defmethod class-name ((class t))
              (rucl::%class-name class))

            (let ((s (make-instance 'stream)))
              (setq *standard-input* s
                    *standard-output* s
                    *error-output* s
                    *trace-output* s
                    *query-io* s
                    *debug-io* s
                    *terminal-io* s))

            (defun function-lambda-expression (fn)
              (check-type fn function)
              (values nil t nil))

            (defun translate-pathname (source from-wildname to-wildname &key)
              (let* ((s (namestring (pathname source)))
                     (f (namestring (pathname from-wildname)))
                     (tpat (namestring (pathname to-wildname)))
                     (fstar (position #\* f))
                     (tstar (position #\* tpat)))
                (if (and fstar tstar)
                    (let* ((prefix (subseq f 0 fstar))
                           (suffix (subseq f (1+ fstar)))
                           (end-pos (- (length s) (length suffix)))
                           (mid (if (and (>= end-pos fstar)
                                         (string= prefix (subseq s 0 (min (length s) fstar)))
                                         (string= suffix (subseq s (max 0 end-pos))))
                                    (subseq s fstar end-pos)
                                    (pathname-name (pathname source)))))
                      (pathname (concatenate 'string
                                             (subseq tpat 0 tstar)
                                             (or mid "")
                                             (subseq tpat (1+ tstar)))))
                    (pathname tpat))))

            (defun invalid-method-error (method format-control &rest args)
              (apply #'error
                     (concatenate 'string "Invalid method ~S: " format-control)
                     method
                     args))

            (defun method-combination-error (format-control &rest args)
              (apply #'error format-control args))

            (defun dribble (&optional pathname)
              (declare (ignore pathname))
              nil)

            (defun ed (&optional x)
              (declare (ignore x))
              (error 'undefined-function :name 'ed))

            (defun y-or-n-p (&optional control &rest arguments)
              (loop
                (fresh-line *query-io*)
                (when control
                  (apply #'format *query-io* control arguments))
                (write-string " (y or n) " *query-io*)
                (finish-output *query-io*)
                (let ((line (read-line *query-io* nil nil)))
                  (when (null line)
                    (return nil))
                  (let ((trimmed (string-trim '(#\Space #\Tab) line)))
                    (when (> (length trimmed) 0)
                      (let ((ch (char-upcase (char trimmed 0))))
                        (cond ((char= ch #\Y) (return t))
                              ((char= ch #\N) (return nil)))))))))

            (defun yes-or-no-p (&optional control &rest arguments)
              (loop
                (fresh-line *query-io*)
                (when control
                  (apply #'format *query-io* control arguments))
                (write-string " (yes or no) " *query-io*)
                (finish-output *query-io*)
                (let ((line (read-line *query-io* nil nil)))
                  (when (null line)
                    (return nil))
                  (let ((trimmed (string-upcase (string-trim '(#\Space #\Tab) line))))
                    (cond ((string= trimmed "YES") (return t))
                          ((string= trimmed "NO") (return nil)))))))
        "#;
        self.eval_str(extra_boot)
            .expect("ANSI 978 extended stdlib must compile and load cleanly");

        // 6. Bind only variable/constant entries that were not yet bound; leave
        //    non-operator type, class, condition, and declaration symbols exported in CL
        //    with `fboundp` = NIL as required by ANSI CL.
        for &sym_name in &ANSI_CL_978_SYMBOLS {
            if sym_name.starts_with('&')
                || matches!(
                    sym_name,
                    "SINGLE-FLOAT" | "DOUBLE-FLOAT" | "SHORT-FLOAT" | "LONG-FLOAT"
                )
            {
                continue;
            }
            let sym_id = self.heap.symbols.intern_in(cl_pkg, sym_name);
            let entry = self.heap.symbols.get(sym_id);
            if self.heap.symbols.val(sym_id) == Value::UNBOUND
                && entry.function == Value::UNBOUND
                && (sym_name.starts_with('*')
                    || sym_name.contains("-FLOAT")
                    || sym_name.contains("-EPSILON")
                    || matches!(sym_name, "+" | "++" | "+++" | "-" | "/" | "//" | "///"))
            {
                self.heap.symbols.set_val(sym_id, Value::NIL);
                let entry = self.heap.symbols.get_mut(sym_id);
                entry.is_special = true;
            }
        }
    }

    fn register_char_and_string_comparisons(&mut self) {
        const CMP_EQ: u8 = 0;
        const CMP_NE: u8 = 1;
        const CMP_LT: u8 = 2;
        const CMP_GT: u8 = 3;
        const CMP_LE: u8 = 4;
        const CMP_GE: u8 = 5;

        fn cmp_chars<const OP: u8, const CI: bool>(
            vm: &mut Vm,
            args: &[Value],
        ) -> Result<Value, crate::ControlSignal> {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "Character comparison requires at least 1 argument",
                    Value::NIL,
                ));
            }
            let mut chars = Vec::with_capacity(args.len());
            for &arg in args {
                let ch = arg
                    .as_char()
                    .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER", arg))?;
                chars.push(if CI { ch.to_ascii_uppercase() } else { ch });
            }
            let ok = if OP == CMP_NE {
                (0..chars.len()).all(|i| ((i + 1)..chars.len()).all(|j| chars[i] != chars[j]))
            } else {
                chars.windows(2).all(|w| match OP {
                    CMP_EQ => w[0] == w[1],
                    CMP_LT => w[0] < w[1],
                    CMP_GT => w[0] > w[1],
                    CMP_LE => w[0] <= w[1],
                    CMP_GE => w[0] >= w[1],
                    _ => false,
                })
            };
            Ok(if ok { Value::T } else { Value::NIL })
        }

        #[inline]
        fn cmp_slices<T: Copy + Ord, const OP: u8>(
            a: &[T],
            b: &[T],
            st1: usize,
            norm: fn(T) -> T,
        ) -> Value {
            let min_len = a.len().min(b.len());
            let mut mm = None;
            let mut ord = std::cmp::Ordering::Equal;
            for i in 0..min_len {
                let ca = norm(a[i]);
                let cb = norm(b[i]);
                match ca.cmp(&cb) {
                    std::cmp::Ordering::Equal => {}
                    o => {
                        mm = Some(st1 + i);
                        ord = o;
                        break;
                    }
                }
            }
            if mm.is_none() {
                ord = a.len().cmp(&b.len());
                if ord != std::cmp::Ordering::Equal {
                    mm = Some(st1 + min_len);
                }
            }
            let end_pos = st1 + min_len;
            match OP {
                CMP_EQ => {
                    if ord == std::cmp::Ordering::Equal {
                        Value::T
                    } else {
                        Value::NIL
                    }
                }
                CMP_NE => mm.map_or(Value::NIL, |p| Value::from_fixnum(p as i64)),
                CMP_LT => {
                    if ord == std::cmp::Ordering::Less {
                        Value::from_fixnum(mm.unwrap_or(end_pos) as i64)
                    } else {
                        Value::NIL
                    }
                }
                CMP_GT => {
                    if ord == std::cmp::Ordering::Greater {
                        Value::from_fixnum(mm.unwrap_or(end_pos) as i64)
                    } else {
                        Value::NIL
                    }
                }
                CMP_LE => {
                    if ord != std::cmp::Ordering::Greater {
                        Value::from_fixnum(mm.unwrap_or(end_pos) as i64)
                    } else {
                        Value::NIL
                    }
                }
                CMP_GE => {
                    if ord != std::cmp::Ordering::Less {
                        Value::from_fixnum(mm.unwrap_or(end_pos) as i64)
                    } else {
                        Value::NIL
                    }
                }
                _ => Value::NIL,
            }
        }

        fn parse_str_cmp_bounds(
            vm: &mut Vm,
            rest: &[Value],
            len1: usize,
            len2: usize,
        ) -> Result<(usize, usize, usize, usize), crate::ControlSignal> {
            vm.validate_keyword_args(rest, &["START1", "END1", "START2", "END2"])?;
            let (mut st1, mut en1, mut st2, mut en2): (
                Option<usize>,
                Option<usize>,
                Option<usize>,
                Option<usize>,
            ) = (None, None, None, None);
            for pair in rest.chunks(2) {
                if pair.len() != 2 {
                    break;
                }
                let kw = vm.designator_str(pair[0]);
                if !matches!(kw.as_str(), "START1" | "END1" | "START2" | "END2") {
                    continue;
                }
                let val_u = if pair[1].is_nil() {
                    None
                } else {
                    Some(
                        pair[1]
                            .as_fixnum()
                            .filter(|&n| n >= 0)
                            .map(|n| n as usize)
                            .ok_or_else(|| {
                                vm.make_error(
                                    "TYPE-ERROR",
                                    "String index must be a non-negative integer or NIL",
                                    pair[1],
                                )
                            })?,
                    )
                };
                match kw.as_str() {
                    "START1" if st1.is_none() => {
                        st1 = Some(val_u.unwrap_or(0).min(len1));
                    }
                    "END1" if en1.is_none() => {
                        en1 = Some(val_u.unwrap_or(len1).min(len1));
                    }
                    "START2" if st2.is_none() => {
                        st2 = Some(val_u.unwrap_or(0).min(len2));
                    }
                    "END2" if en2.is_none() => {
                        en2 = Some(val_u.unwrap_or(len2).min(len2));
                    }
                    _ => {}
                }
            }
            let s1 = st1.unwrap_or(0);
            let e1 = en1.unwrap_or(len1);
            let s2 = st2.unwrap_or(0);
            let e2 = en2.unwrap_or(len2);
            Ok((s1, e1.max(s1), s2, e2.max(s2)))
        }

        fn cmp_strs<const OP: u8, const CI: bool>(
            vm: &mut Vm,
            args: &[Value],
        ) -> Result<Value, crate::ControlSignal> {
            if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "String comparison requires 2 string designators and keyword pairs",
                    Value::NIL,
                ));
            }
            if !CI && OP == CMP_EQ && args.len() == 2 {
                return string_eq_values(vm, args[0], args[1]);
            }
            if is_fast_str(vm, args[0])
                && is_fast_str(vm, args[1])
                && let Some(ascii_lens) = vm
                    .heap
                    .with_str(args[0], |a| {
                        vm.heap.with_str(args[1], |b| {
                            (a.is_ascii() && b.is_ascii()).then_some((a.len(), b.len()))
                        })
                    })
                    .flatten()
                    .flatten()
            {
                let (st1, en1, st2, en2) = parse_str_cmp_bounds(
                    vm,
                    args.get(2..).unwrap_or(&[]),
                    ascii_lens.0,
                    ascii_lens.1,
                )?;
                let norm: fn(u8) -> u8 = if CI {
                    |b: u8| b.to_ascii_uppercase()
                } else {
                    |b: u8| b
                };
                if let Some(out) = vm
                    .heap
                    .with_str(args[0], |a| {
                        vm.heap.with_str(args[1], |b| {
                            cmp_slices::<u8, OP>(
                                &a.as_bytes()[st1..en1],
                                &b.as_bytes()[st2..en2],
                                st1,
                                norm,
                            )
                        })
                    })
                    .flatten()
                {
                    return Ok(out);
                }
            }
            let s1: Vec<char> = vm.string_designator_exact(args[0])?.chars().collect();
            let s2: Vec<char> = vm.string_designator_exact(args[1])?.chars().collect();
            let (st1, en1, st2, en2) =
                parse_str_cmp_bounds(vm, args.get(2..).unwrap_or(&[]), s1.len(), s2.len())?;
            let norm: fn(char) -> char = if CI {
                |c: char| c.to_ascii_uppercase()
            } else {
                |c: char| c
            };
            Ok(cmp_slices::<char, OP>(
                &s1[st1..en1],
                &s2[st2..en2],
                st1,
                norm,
            ))
        }

        let specs: [(&str, crate::BuiltinFn); 24] = [
            ("CHAR=", cmp_chars::<CMP_EQ, false>),
            ("CHAR/=", cmp_chars::<CMP_NE, false>),
            ("CHAR<", cmp_chars::<CMP_LT, false>),
            ("CHAR>", cmp_chars::<CMP_GT, false>),
            ("CHAR<=", cmp_chars::<CMP_LE, false>),
            ("CHAR>=", cmp_chars::<CMP_GE, false>),
            ("CHAR-EQUAL", cmp_chars::<CMP_EQ, true>),
            ("CHAR-NOT-EQUAL", cmp_chars::<CMP_NE, true>),
            ("CHAR-LESSP", cmp_chars::<CMP_LT, true>),
            ("CHAR-GREATERP", cmp_chars::<CMP_GT, true>),
            ("CHAR-NOT-GREATERP", cmp_chars::<CMP_LE, true>),
            ("CHAR-NOT-LESSP", cmp_chars::<CMP_GE, true>),
            ("STRING=", cmp_strs::<CMP_EQ, false>),
            ("STRING/=", cmp_strs::<CMP_NE, false>),
            ("STRING<", cmp_strs::<CMP_LT, false>),
            ("STRING>", cmp_strs::<CMP_GT, false>),
            ("STRING<=", cmp_strs::<CMP_LE, false>),
            ("STRING>=", cmp_strs::<CMP_GE, false>),
            ("STRING-EQUAL", cmp_strs::<CMP_EQ, true>),
            ("STRING-NOT-EQUAL", cmp_strs::<CMP_NE, true>),
            ("STRING-LESSP", cmp_strs::<CMP_LT, true>),
            ("STRING-GREATERP", cmp_strs::<CMP_GT, true>),
            ("STRING-NOT-GREATERP", cmp_strs::<CMP_LE, true>),
            ("STRING-NOT-LESSP", cmp_strs::<CMP_GE, true>),
        ];
        for (name, func) in specs {
            self.def_builtin(name, func);
        }
    }
}

/// Compare two 2-arg Common Lisp string designators with `STRING=` semantics.
#[inline]
fn is_fast_str(vm: &Vm, v: Value) -> bool {
    v.as_short_str_bytes().is_some()
        || v.as_vector().is_some_and(|(sub, idx)| {
            sub == 1
                && !vm.string_stream_modes.contains_key(&idx)
                && !vm.file_streams.contains_key(&idx)
                && vm.heap.vector_meta.get(&idx).is_none_or(|m| {
                    m.displaced_to.is_none()
                        && m.dimensions.as_ref().is_none_or(|d| d.len() == 1)
                })
        })
}

pub(crate) fn string_eq_values(
    vm: &mut Vm,
    a: Value,
    b: Value,
) -> Result<Value, crate::ControlSignal> {
    if a == b && is_fast_str(vm, a) {
        return Ok(Value::T);
    }
    if is_fast_str(vm, a)
        && is_fast_str(vm, b)
        && let Some(eq) = vm
            .heap
            .with_str(a, |sa| vm.heap.with_str(b, |sb| sa == sb))
            .flatten()
    {
        return Ok(if eq { Value::T } else { Value::NIL });
    }
    let s1 = vm.string_designator_exact(a)?;
    let s2 = vm.string_designator_exact(b)?;
    Ok(if s1 == s2 { Value::T } else { Value::NIL })
}

fn split_posix_path(path: &str) -> (Option<String>, Option<String>, Option<String>) {
    let (dir, fname) = match path.rfind('/') {
        Some(idx) => (Some(path[..=idx].to_string()), &path[idx + 1..]),
        None => (None, path),
    };
    if fname.is_empty() {
        return (dir, None, None);
    }
    match fname.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < fname.len() => (
            dir,
            Some(fname[..dot].to_string()),
            Some(fname[dot + 1..].to_string()),
        ),
        _ => (dir, Some(fname.to_string()), None),
    }
}

impl Vm {
    pub(crate) fn flatten_initial_contents(
        &mut self,
        dims: &[usize],
        val: Value,
        out: &mut Vec<Value>,
    ) -> Result<(), crate::ControlSignal> {
        if dims.is_empty() {
            out.push(val);
            return Ok(());
        }
        let expected_len = dims[0];
        let elems: Vec<Value> = if val.is_list() {
            self.heap
                .list_to_vec(val)
                .map_err(|m| self.make_error("TYPE-ERROR", &m, val))?
        } else if self.heap.is_str(val) {
            self.heap
                .get_str(val)
                .unwrap_or_default()
                .chars()
                .map(Value::from_char)
                .collect()
        } else if let Some((_, v_idx)) = val.as_vector() {
            let active = self.heap.vector_active_len(val).unwrap_or(0);
            match self.heap.vectors[v_idx as usize].clone() {
                rucl_core::SpecializedVector::General(v) => {
                    v.into_iter().take(active).collect()
                }
                rucl_core::SpecializedVector::GeneralSlice { .. } => self
                    .heap
                    .vectors
                    .general_at(v_idx as usize)
                    .unwrap_or(&[])
                    .iter()
                    .take(active)
                    .copied()
                    .collect(),
                rucl_core::SpecializedVector::U8(v) => v
                    .into_iter()
                    .take(active)
                    .map(|b| Value::from_fixnum(i64::from(b)))
                    .collect(),
                rucl_core::SpecializedVector::I32(v) => v
                    .into_iter()
                    .take(active)
                    .map(|n| Value::from_fixnum(i64::from(n)))
                    .collect(),
                rucl_core::SpecializedVector::F64(v) => v
                    .into_iter()
                    .take(active)
                    .map(|f| self.heap.alloc_f64(f))
                    .collect(),
                rucl_core::SpecializedVector::String(s) => {
                    s.chars().take(active).map(Value::from_char).collect()
                }
                rucl_core::SpecializedVector::StringSlice {
                    base_idx,
                    start,
                    len,
                } => {
                    let st = start as usize;
                    let en = st + (len as usize);
                    self.heap.vectors[base_idx as usize]
                        .as_str()
                        .unwrap_or("")[st..en]
                        .chars()
                        .take(active)
                        .map(Value::from_char)
                        .collect()
                }
            }
        } else {
            return Err(self.make_error(
                "TYPE-ERROR",
                "Expected sequence for :INITIAL-CONTENTS",
                val,
            ));
        };
        if elems.len() != expected_len {
            return Err(self.make_error(
                "ERROR",
                "Initial contents length does not match array dimension",
                val,
            ));
        }
        for el in elems {
            self.flatten_initial_contents(&dims[1..], el, out)?;
        }
        Ok(())
    }

    fn bit_array_info(&mut self, val: Value) -> Result<(u32, Vec<usize>), crate::ControlSignal> {
        let Some((5, v_idx)) = val.as_vector() else {
            return Err(self.make_error("TYPE-ERROR", "Expected a BIT-ARRAY", val));
        };
        let dims = self.heap.vector_dimensions(val).map_or_else(
            || vec![self.heap.vector_total_size(val).unwrap_or(0)],
            <[usize]>::to_vec,
        );
        Ok((v_idx, dims))
    }

    fn read_bit_at(&self, arr: Value, i: usize) -> Result<u8, crate::ControlSignal> {
        let (root, root_idx) = self.heap.resolve_displaced(arr, i);
        if let Some((5, v_idx)) = root.as_vector()
            && let rucl_core::SpecializedVector::U8(bits) = &self.heap.vectors[v_idx as usize]
        {
            return Ok(bits.get(root_idx).copied().unwrap_or(0) & 1);
        }
        Err(self.make_error("TYPE-ERROR", "Expected BIT-ARRAY storage", arr))
    }

    fn write_bit_at(&mut self, arr: Value, i: usize, bit: u8) {
        let (root, root_idx) = self.heap.resolve_displaced(arr, i);
        if let Some((5, v_idx)) = root.as_vector()
            && let rucl_core::SpecializedVector::U8(dst) = &mut self.heap.vectors[v_idx as usize]
        {
            if dst.len() <= root_idx {
                dst.resize(root_idx + 1, 0);
            }
            dst[root_idx] = bit & 1;
        }
    }

    fn eval_bit_binary(
        &mut self,
        args: &[Value],
        op: fn(u8, u8) -> u8,
    ) -> Result<Value, crate::ControlSignal> {
        if args.len() < 2 || args.len() > 3 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "Bit-array logical operation requires 2 or 3 arguments",
                Value::NIL,
            ));
        }
        let (idx1, dims1) = self.bit_array_info(args[0])?;
        let (_idx2, dims2) = self.bit_array_info(args[1])?;
        if dims1 != dims2 {
            return Err(self.make_error(
                "ERROR",
                "Bit arrays must have identical dimensions",
                args[1],
            ));
        }
        let total: usize = dims1.iter().product();
        let mut out_bits = Vec::with_capacity(total);
        for i in 0..total {
            let a = self.read_bit_at(args[0], i)?;
            let b = self.read_bit_at(args[1], i)?;
            out_bits.push(op(a, b) & 1);
        }
        self.write_bit_result(args[0], idx1, dims1, args.get(2).copied(), out_bits)
    }

    fn eval_bit_not(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.is_empty() || args.len() > 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "BIT-NOT requires 1 or 2 arguments",
                Value::NIL,
            ));
        }
        let (idx1, dims1) = self.bit_array_info(args[0])?;
        let total: usize = dims1.iter().product();
        let mut out_bits = Vec::with_capacity(total);
        for i in 0..total {
            let a = self.read_bit_at(args[0], i)?;
            out_bits.push((!a) & 1);
        }
        self.write_bit_result(args[0], idx1, dims1, args.get(1).copied(), out_bits)
    }

    fn write_bit_result(
        &mut self,
        first_arr: Value,
        _idx1: u32,
        dims1: Vec<usize>,
        opt_arg: Option<Value>,
        out_bits: Vec<u8>,
    ) -> Result<Value, crate::ControlSignal> {
        match opt_arg {
            None | Some(Value::NIL) => {
                let res = self.heap.alloc_bit_vector(out_bits, None, false);
                if dims1.len() != 1 {
                    self.heap.set_vector_dimensions(res, dims1);
                }
                Ok(res)
            }
            Some(Value::T) => {
                for (i, &bit) in out_bits.iter().enumerate() {
                    self.write_bit_at(first_arr, i, bit);
                }
                Ok(first_arr)
            }
            Some(dest) => {
                let (_dest_idx, dest_dims) = self.bit_array_info(dest)?;
                if dest_dims != dims1 {
                    return Err(self.make_error(
                        "ERROR",
                        "Result bit array must have identical dimensions",
                        dest,
                    ));
                }
                for (i, &bit) in out_bits.iter().enumerate() {
                    self.write_bit_at(dest, i, bit);
                }
                Ok(dest)
            }
        }
    }

    pub(crate) fn parse_seq_bounds(
        &mut self,
        len: usize,
        start_val: Option<Value>,
        end_val: Option<Value>,
        site: Value,
    ) -> Result<(usize, usize), crate::ControlSignal> {
        let start = match start_val {
            None => 0,
            Some(v) => v
                .as_fixnum()
                .filter(|&n| n >= 0 && (n as usize) <= len)
                .ok_or_else(|| {
                    self.make_error("TYPE-ERROR", "Invalid :START bounding index", v)
                })? as usize,
        };
        let end = match end_val {
            None | Some(Value::NIL) => len,
            Some(v) => v
                .as_fixnum()
                .filter(|&n| n >= 0 && (n as usize) <= len)
                .ok_or_else(|| {
                    self.make_error("TYPE-ERROR", "Invalid :END bounding index", v)
                })? as usize,
        };
        if start > end {
            return Err(self.make_error(
                "ERROR",
                ":START bounding index exceeds :END bounding index",
                site,
            ));
        }
        Ok((start, end))
    }

    fn build_seq_like(
        &mut self,
        template: Value,
        elems: Vec<Value>,
    ) -> Result<Value, crate::ControlSignal> {
        if template.is_list() {
            return Ok(self.heap.list(&elems));
        }
        if self.heap.is_str(template) {
            let mut s = String::with_capacity(elems.len());
            for v in elems {
                let ch = v.as_char().ok_or_else(|| {
                    self.make_error("TYPE-ERROR", "Expected CHARACTER for string sequence", v)
                })?;
                s.push(ch);
            }
            return Ok(self.alloc_string_like(template, s));
        }
        if let Some((5, _)) = template.as_vector() {
            let mut bits = Vec::with_capacity(elems.len());
            for v in elems {
                let b = match v.as_fixnum() {
                    Some(0) => 0u8,
                    Some(1) => 1u8,
                    _ => {
                        return Err(self.make_error(
                            "TYPE-ERROR",
                            "Expected BIT (0 or 1) for bit-vector",
                            v,
                        ));
                    }
                };
                bits.push(b);
            }
            return Ok(self.heap.alloc_bit_vector(bits, None, false));
        }
        if let Some((_, v_idx)) = template.as_vector()
            && matches!(
                self.heap.vectors.get(v_idx as usize),
                Some(rucl_core::SpecializedVector::F64(_))
            )
        {
            let mut fs = Vec::with_capacity(elems.len());
            for v in elems {
                let f = self.num_to_f64(v)?;
                fs.push(f);
            }
            return Ok(self.heap.alloc_f64_vector(fs));
        }
        Ok(self.heap.alloc_vector(elems))
    }

    fn build_seq_of_type(
        &mut self,
        result_type: Value,
        elems: Vec<Value>,
    ) -> Result<Value, crate::ControlSignal> {
        let (head_name, elem_ty, req_len) = if let Some(sr) = result_type.as_symbol_raw() {
            (self.heap.symbols.name(SymbolId(sr)).to_string(), None, None)
        } else if result_type.is_cons() {
            let parts = self
                .heap
                .list_to_vec(result_type)
                .map_err(|m| self.make_error("TYPE-ERROR", &m, result_type))?;
            let head = parts
                .first()
                .and_then(|v| v.as_symbol_raw())
                .map(|s| self.heap.symbols.name(SymbolId(s)).to_string())
                .unwrap_or_default();
            let (et, rl) = match head.as_str() {
                "VECTOR" | "ARRAY" | "SIMPLE-ARRAY" => {
                    let et = parts
                        .get(1)
                        .and_then(|v| v.as_symbol_raw())
                        .map(|s| self.heap.symbols.name(SymbolId(s)).to_string());
                    let rl = parts.get(2).and_then(|v| {
                        v.as_fixnum().map(|n| n as usize).or_else(|| {
                            if v.is_cons() {
                                self.heap
                                    .list_to_vec(*v)
                                    .ok()
                                    .filter(|d| d.len() == 1)
                                    .and_then(|d| d[0].as_fixnum().map(|n| n as usize))
                            } else {
                                None
                            }
                        })
                    });
                    (et, rl)
                }
                "SIMPLE-VECTOR" | "STRING" | "SIMPLE-STRING" | "BASE-STRING"
                | "SIMPLE-BASE-STRING" | "BIT-VECTOR" | "SIMPLE-BIT-VECTOR" => {
                    let rl = parts.get(1).and_then(|v| v.as_fixnum().map(|n| n as usize));
                    (None, rl)
                }
                _ => (None, None),
            };
            (head, et, rl)
        } else {
            return Err(self.make_error("TYPE-ERROR", "Invalid sequence result-type", result_type));
        };
        if let Some(expected) = req_len
            && expected != elems.len()
        {
            return Err(self.make_error(
                "TYPE-ERROR",
                "Result sequence length does not match specified type",
                result_type,
            ));
        }
        match head_name.as_str() {
            "LIST" => Ok(self.heap.list(&elems)),
            "CONS" => {
                if elems.is_empty() {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "Cannot create empty CONS sequence",
                        result_type,
                    ));
                }
                Ok(self.heap.list(&elems))
            }
            "NULL" => {
                if !elems.is_empty() {
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        "Cannot create non-empty NULL sequence",
                        result_type,
                    ));
                }
                Ok(Value::NIL)
            }
            "STRING" | "SIMPLE-STRING" | "BASE-STRING" | "SIMPLE-BASE-STRING" => {
                let mut s = String::with_capacity(elems.len());
                for v in elems {
                    let ch = v.as_char().ok_or_else(|| {
                        self.make_error("TYPE-ERROR", "Expected CHARACTER for STRING", v)
                    })?;
                    s.push(ch);
                }
                Ok(self.heap.alloc_mutable_string(s))
            }
            "BIT-VECTOR" | "SIMPLE-BIT-VECTOR" => {
                let mut bits = Vec::with_capacity(elems.len());
                for v in elems {
                    let b = match v.as_fixnum() {
                        Some(0) => 0u8,
                        Some(1) => 1u8,
                        _ => {
                            return Err(self.make_error(
                                "TYPE-ERROR",
                                "Expected BIT (0 or 1) for BIT-VECTOR",
                                v,
                            ));
                        }
                    };
                    bits.push(b);
                }
                Ok(self.heap.alloc_bit_vector(bits, None, false))
            }
            "VECTOR" | "SIMPLE-VECTOR" | "ARRAY" | "SIMPLE-ARRAY" | "SEQUENCE" => {
                if matches!(
                    elem_ty.as_deref(),
                    Some("CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR")
                ) {
                    let mut s = String::with_capacity(elems.len());
                    for v in elems {
                        let ch = v.as_char().ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "Expected CHARACTER", v)
                        })?;
                        s.push(ch);
                    }
                    let out = self.heap.alloc_mutable_string(s);
                    if matches!(elem_ty.as_deref(), Some("BASE-CHAR" | "STANDARD-CHAR"))
                        && let Some((_, v_idx)) = out.as_vector()
                    {
                        self.base_char_arrays.insert(v_idx);
                    }
                    return Ok(out);
                }
                if elem_ty.as_deref() == Some("BIT") {
                    let mut bits = Vec::with_capacity(elems.len());
                    for v in elems {
                        let b = match v.as_fixnum() {
                            Some(0) => 0u8,
                            Some(1) => 1u8,
                            _ => {
                                return Err(self.make_error("TYPE-ERROR", "Expected BIT", v));
                            }
                        };
                        bits.push(b);
                    }
                    return Ok(self.heap.alloc_bit_vector(bits, None, false));
                }
                Ok(self.heap.alloc_vector(elems))
            }
            _ => Err(self.make_error("TYPE-ERROR", "Invalid sequence result-type", result_type)),
        }
    }

    pub(crate) fn validate_keyword_args(
        &self,
        rest: &[Value],
        allowed: &[&str],
    ) -> Result<(), crate::ControlSignal> {
        if !rest.len().is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "Odd number of keyword arguments",
                Value::NIL,
            ));
        }
        let mut allow_other_keys: Option<bool> = None;
        for pair in rest.as_chunks::<2>().0 {
            if let Some(sr) = pair[0].as_symbol_raw()
                && self.heap.symbols.is_keyword(SymbolId(sr))
                && self.heap.symbols.name(SymbolId(sr)) == "ALLOW-OTHER-KEYS"
                && allow_other_keys.is_none()
            {
                allow_other_keys = Some(pair[1].is_truthy());
            }
        }
        if allow_other_keys == Some(true) {
            return Ok(());
        }
        for pair in rest.as_chunks::<2>().0 {
            let Some(sr) = pair[0].as_symbol_raw() else {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "Keyword argument indicator must be a keyword symbol",
                    pair[0],
                ));
            };
            if !self.heap.symbols.is_keyword(SymbolId(sr)) {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "Keyword argument indicator must be in KEYWORD package",
                    pair[0],
                ));
            }
            let name = self.heap.symbols.name(SymbolId(sr));
            if name != "ALLOW-OTHER-KEYS" && !allowed.contains(&name) {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    &format!("Unknown keyword argument :{name}"),
                    pair[0],
                ));
            }
        }
        Ok(())
    }

    /// Native `UNION`/`NUNION` (`mode=0`), `INTERSECTION`/`NINTERSECTION` (`1`),
    /// `SET-DIFFERENCE`/`NSET-DIFFERENCE` (`2`), and `SUBSETP` (`3`) with strict ANSI
    /// keyword, proper-list, and `:KEY`/`:TEST`/`:TEST-NOT` validation.
    pub(crate) fn eval_list_set_op(
        &mut self,
        args: &[Value],
        mode: u8,
    ) -> Result<Value, crate::ControlSignal> {
        if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "Set operation requires 2 lists and optional keyword pairs",
                Value::NIL,
            ));
        }
        self.validate_keyword_args(&args[2..], &["KEY", "TEST", "TEST-NOT"])?;
        let mut key_seen = false;
        let mut key_fn: Option<Value> = None;
        let mut test_fn: Option<(Value, bool)> = None;
        for pair in args[2..].as_chunks::<2>().0 {
            match self.designator_str(pair[0]).as_str() {
                "KEY" if !key_seen => {
                    key_seen = true;
                    if !pair[1].is_nil() {
                        key_fn = Some(self.resolve_callable(pair[1])?);
                    }
                }
                "TEST" if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, false));
                    }
                }
                "TEST-NOT" if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, true));
                    }
                }
                _ => {}
            }
        }
        let elems1 = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("TYPE-ERROR", &m, args[0]))?;
        let elems2 = self
            .heap
            .list_to_vec(args[1])
            .map_err(|m| self.make_error("TYPE-ERROR", &m, args[1]))?;
        let mut keys1 = Vec::with_capacity(elems1.len());
        for &e in &elems1 {
            keys1.push(if let Some(kf) = key_fn {
                self.call_function_fast(kf, &[e])?
            } else {
                e
            });
        }
        let mut keys2 = Vec::with_capacity(elems2.len());
        for &e in &elems2 {
            keys2.push(if let Some(kf) = key_fn {
                self.call_function_fast(kf, &[e])?
            } else {
                e
            });
        }
        let matches = |vm: &mut Self, k1: Value, k2: Value| -> Result<bool, crate::ControlSignal> {
            if let Some((tf, inv)) = test_fn {
                let r = vm.call_function_fast(tf, &[k1, k2])?.is_truthy();
                Ok(if inv { !r } else { r })
            } else {
                Ok(vm.values_eql(k1, k2))
            }
        };
        let out = match mode {
            0 => {
                let mut res = Vec::new();
                for (i, &e1) in elems1.iter().enumerate() {
                    let k1 = keys1[i];
                    let mut found = false;
                    for &k2 in &keys2 {
                        if matches(self, k1, k2)? {
                            found = true;
                            break;
                        }
                    }
                    if !found {
                        res.push(e1);
                    }
                }
                res.extend(elems2);
                self.clear_stale_mv();
                self.heap.list(&res)
            }
            1 => {
                let mut res = Vec::new();
                for (i, &e1) in elems1.iter().enumerate() {
                    let k1 = keys1[i];
                    for &k2 in &keys2 {
                        if matches(self, k1, k2)? {
                            res.push(e1);
                            break;
                        }
                    }
                }
                self.clear_stale_mv();
                self.heap.list(&res)
            }
            2 => {
                let mut res = Vec::new();
                for (i, &e1) in elems1.iter().enumerate() {
                    let k1 = keys1[i];
                    let mut found = false;
                    for &k2 in &keys2 {
                        if matches(self, k1, k2)? {
                            found = true;
                            break;
                        }
                    }
                    if !found {
                        res.push(e1);
                    }
                }
                self.clear_stale_mv();
                self.heap.list(&res)
            }
            _ => {
                for &k1 in &keys1 {
                    let mut found = false;
                    for &k2 in &keys2 {
                        if matches(self, k1, k2)? {
                            found = true;
                            break;
                        }
                    }
                    if !found {
                        self.clear_stale_mv();
                        return Ok(Value::NIL);
                    }
                }
                self.clear_stale_mv();
                Value::T
            }
        };
        Ok(out)
    }

    fn eval_seq_remove_duplicates(
        &mut self,
        args: &[Value],
    ) -> Result<Value, crate::ControlSignal> {
        if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "REMOVE-DUPLICATES/DELETE-DUPLICATES requires a sequence and keyword pairs",
                Value::NIL,
            ));
        }
        self.validate_keyword_args(
            &args[1..],
            &["FROM-END", "TEST", "TEST-NOT", "START", "END", "KEY"],
        )?;
        let seq = args[0];
        let mut from_end: Option<bool> = None;
        let mut start_val: Option<Value> = None;
        let mut end_val: Option<Value> = None;
        let mut key_fn: Option<Option<Value>> = None;
        let mut test_fn: Option<(Value, bool)> = None;
        for pair in args[1..].as_chunks::<2>().0 {
            match self.designator_str(pair[0]).as_str() {
                "FROM-END" if from_end.is_none() => from_end = Some(pair[1].is_truthy()),
                "START" if start_val.is_none() => start_val = Some(pair[1]),
                "END" if end_val.is_none() => end_val = Some(pair[1]),
                "KEY" if key_fn.is_none() => {
                    key_fn = Some(if pair[1].is_nil() {
                        None
                    } else {
                        Some(self.resolve_callable(pair[1])?)
                    });
                }
                "TEST" if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, false));
                    }
                }
                "TEST-NOT" if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, true));
                    }
                }
                _ => {}
            }
        }
        let from_end = from_end.unwrap_or(false);
        let key_fn = key_fn.flatten();
        let elems = self.sequence_elements(seq)?;
        let (start, end) = self.parse_seq_bounds(elems.len(), start_val, end_val, seq)?;
        let mut keys = Vec::with_capacity(end.saturating_sub(start));
        for &item in &elems[start..end] {
            let k = if let Some(kf) = key_fn {
                let mut tmp_env = crate::LexicalEnv::new();
                self.apply_function(kf, &[item], &mut tmp_env)?
            } else {
                item
            };
            keys.push(k);
        }
        let mut out = Vec::with_capacity(elems.len());
        out.extend_from_slice(&elems[..start]);
        let seg_len = keys.len();
        for i in 0..seg_len {
            let mut is_dup = false;
            if from_end {
                // Keep first (leftmost) occurrence: duplicate if any earlier j < i matches.
                for j in 0..i {
                    let matched = if let Some((tf, neg)) = test_fn {
                        let mut tmp_env = crate::LexicalEnv::new();
                        let r = self
                            .apply_function(tf, &[keys[j], keys[i]], &mut tmp_env)?
                            .is_truthy();
                        if neg { !r } else { r }
                    } else {
                        self.values_eql(keys[j], keys[i])
                    };
                    if matched {
                        is_dup = true;
                        break;
                    }
                }
            } else {
                // Default (from_end == false): keep last (rightmost) occurrence;
                // duplicate if any later j > i matches.
                for j in (i + 1)..seg_len {
                    let matched = if let Some((tf, neg)) = test_fn {
                        let mut tmp_env = crate::LexicalEnv::new();
                        let r = self
                            .apply_function(tf, &[keys[i], keys[j]], &mut tmp_env)?
                            .is_truthy();
                        if neg { !r } else { r }
                    } else {
                        self.values_eql(keys[i], keys[j])
                    };
                    if matched {
                        is_dup = true;
                        break;
                    }
                }
            }
            if !is_dup {
                out.push(elems[start + i]);
            }
        }
        out.extend_from_slice(&elems[end..]);
        self.clear_stale_mv();
        self.build_seq_like(seq, out)
    }

    fn eval_seq_substitute_common(
        &mut self,
        args: &[Value],
        by_predicate: bool,
        invert_pred: bool,
        in_place: bool,
    ) -> Result<Value, crate::ControlSignal> {
        if args.len() < 3 || !(args.len() - 3).is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "SUBSTITUTE/NSUBSTITUTE requires newitem, olditem/pred, sequence, and keyword pairs",
                Value::NIL,
            ));
        }
        let allowed_kws: &[&str] = if by_predicate {
            &["FROM-END", "START", "END", "COUNT", "KEY"]
        } else {
            &["FROM-END", "TEST", "TEST-NOT", "START", "END", "COUNT", "KEY"]
        };
        self.validate_keyword_args(&args[3..], allowed_kws)?;
        let new_item = args[0];
        let old_or_pred = args[1];
        let seq = args[2];
        let mut from_end_opt: Option<bool> = None;
        let mut start_val: Option<Value> = None;
        let mut end_seen = false;
        let mut end_val: Option<Value> = None;
        let mut count_seen = false;
        let mut count_limit: usize = usize::MAX;
        let mut key_seen = false;
        let mut key_fn: Option<Value> = None;
        let mut test_fn: Option<(Value, bool)> = None;
        for pair in args[3..].as_chunks::<2>().0 {
            match self.designator_str(pair[0]).as_str() {
                "FROM-END" if from_end_opt.is_none() => from_end_opt = Some(pair[1].is_truthy()),
                "START" if start_val.is_none() => start_val = Some(pair[1]),
                "END" if !end_seen => {
                    end_seen = true;
                    end_val = Some(pair[1]);
                }
                "COUNT" if !count_seen => {
                    count_seen = true;
                    if pair[1].is_nil() {
                        count_limit = usize::MAX;
                    } else if let Some(n) = pair[1].as_fixnum() {
                        count_limit = if n <= 0 { 0 } else { n as usize };
                    } else if let Some(bi) = self.heap.get_bigint(pair[1]) {
                        count_limit = if bi.is_negative() { 0 } else { usize::MAX };
                    } else {
                        return Err(self.make_error(
                            "TYPE-ERROR",
                            ":COUNT must be an integer or NIL",
                            pair[1],
                        ));
                    }
                }
                "KEY" if !key_seen => {
                    key_seen = true;
                    if !pair[1].is_nil() {
                        key_fn = Some(self.resolve_callable(pair[1])?);
                    }
                }
                "TEST" if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, false));
                    }
                }
                "TEST-NOT" if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, true));
                    }
                }
                _ => {}
            }
        }
        let from_end = from_end_opt.unwrap_or(false);
        let pred = if by_predicate {
            Some(self.resolve_callable(old_or_pred)?)
        } else {
            None
        };
        let mut elems = self.sequence_elements(seq)?;
        let (start, end) = self.parse_seq_bounds(elems.len(), start_val, end_val, seq)?;
        let mut replaced_indices = Vec::new();
        let mut remaining = count_limit;
        if remaining > 0 && start < end {
            let indices: Box<dyn Iterator<Item = usize>> = if from_end {
                Box::new((start..end).rev())
            } else {
                Box::new(start..end)
            };
            for i in indices {
                if remaining == 0 {
                    break;
                }
                let item = elems[i];
                let target = if let Some(kf) = key_fn {
                    self.call_function_fast(kf, &[item])?
                } else {
                    item
                };
                let matched = if let Some(p) = pred {
                    let m = self.call_function_fast(p, &[target])?.is_truthy();
                    if invert_pred { !m } else { m }
                } else if let Some((tf, inv)) = test_fn {
                    let m = self.call_function_fast(tf, &[old_or_pred, target])?.is_truthy();
                    if inv { !m } else { m }
                } else {
                    self.values_eql(old_or_pred, target)
                };
                if matched {
                    elems[i] = new_item;
                    replaced_indices.push(i);
                    remaining -= 1;
                }
            }
        }
        self.clear_stale_mv();
        if in_place {
            if seq.is_list() {
                let mut cur = seq;
                let mut idx = 0usize;
                while let Some(cid) = cur.as_cons() {
                    if idx < elems.len() {
                        self.heap.conses.set_car(cid, elems[idx]);
                    }
                    cur = self.heap.conses.cdr(cid);
                    idx += 1;
                }
                return Ok(seq);
            }
            for i in replaced_indices {
                self.write_array_elem(seq, i, new_item, seq)?;
            }
            Ok(seq)
        } else {
            self.build_seq_like(seq, elems)
        }
    }

    fn eval_seq_fill(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "FILL requires sequence, item, and optional :START/:END",
                Value::NIL,
            ));
        }
        self.validate_keyword_args(&args[2..], &["START", "END"])?;
        let seq = args[0];
        let item = args[1];
        let mut start_val: Option<Value> = None;
        let mut end_seen = false;
        let mut end_val: Option<Value> = None;
        for pair in args[2..].as_chunks::<2>().0 {
            match self.designator_str(pair[0]).as_str() {
                "START" if start_val.is_none() => start_val = Some(pair[1]),
                "END" if !end_seen => {
                    end_seen = true;
                    end_val = Some(pair[1]);
                }
                _ => {}
            }
        }
        let len = if seq.is_list() {
            self.heap
                .list_to_vec(seq)
                .map_err(|m| self.make_error("TYPE-ERROR", &m, seq))?
                .len()
        } else if self.heap.is_str(seq) {
            self.heap
                .vector_active_len(seq)
                .or_else(|| self.heap.with_str(seq, |s| s.chars().count()))
                .unwrap_or(0)
        } else if seq.as_vector().is_some()
            && self.heap.vector_dimensions(seq).is_none_or(|d| d.len() == 1)
        {
            self.heap.vector_active_len(seq).unwrap_or(0)
        } else {
            return Err(self.make_error("TYPE-ERROR", "FILL expects a SEQUENCE", seq));
        };
        let (start, end) = self.parse_seq_bounds(len, start_val, end_val, seq)?;
        if seq.is_list() {
            let mut cur = seq;
            let mut idx = 0usize;
            while idx < end
                && let Some(cid) = cur.as_cons()
            {
                if idx >= start {
                    self.heap.conses.set_car(cid, item);
                }
                cur = self.heap.conses.cdr(cid);
                idx += 1;
            }
            return Ok(seq);
        }
        // Native Rust vectorized `slice::fill` fast path for simple vectors without metadata
        // (avoids per-element tag checks, bounds checks, and `vector_meta` HashMap lookups).
        if let Some((sub, idx)) = seq.as_vector()
            && !self.heap.vector_meta.contains_key(&idx)
        {
            let f_opt = if matches!(
                self.heap.vectors[idx as usize],
                rucl_core::SpecializedVector::F64(_)
            ) {
                self.num_to_f64(item).ok()
            } else {
                None
            };
            let handled = match &mut self.heap.vectors[idx as usize] {
                rucl_core::SpecializedVector::General(v) if sub == 0 => {
                    v[start..end].fill(item);
                    true
                }
                rucl_core::SpecializedVector::U8(v) => {
                    if let Some(n) = item.as_fixnum()
                        && (sub == 5 && (0..=1).contains(&n) || sub != 5 && (0..=255).contains(&n))
                    {
                        v[start..end].fill(n as u8);
                        true
                    } else {
                        false
                    }
                }
                rucl_core::SpecializedVector::I32(v) => {
                    if let Some(n) = item.as_fixnum()
                        && let Ok(i) = i32::try_from(n)
                    {
                        v[start..end].fill(i);
                        true
                    } else {
                        false
                    }
                }
                rucl_core::SpecializedVector::F64(v) => {
                    if let Some(f) = f_opt {
                        v[start..end].fill(f);
                        true
                    } else {
                        false
                    }
                }
                rucl_core::SpecializedVector::String(s)
                    if sub == 1 && s.is_ascii() =>
                {
                    if let Some(ch) = item.as_char()
                        && ch.is_ascii()
                    {
                        let mut bytes = std::mem::take(s).into_bytes();
                        bytes[start..end].fill(ch as u8);
                        // SAFETY: Verified both original string and replacement byte are ASCII (< 0x80).
                        *s = String::from_utf8(bytes).expect("ASCII fill stays valid UTF-8");
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            };
            if handled {
                self.heap.vectors.mark_dirty(idx);
                return Ok(seq);
            }
        }
        for i in start..end {
            self.write_array_elem(seq, i, item, seq)?;
        }
        Ok(seq)
    }

    fn eval_seq_mismatch(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "MISMATCH requires 2 sequences and optional keyword pairs",
                Value::NIL,
            ));
        }
        self.validate_keyword_args(
            &args[2..],
            &[
                "FROM-END",
                "TEST",
                "TEST-NOT",
                "KEY",
                "START1",
                "END1",
                "START2",
                "END2",
            ],
        )?;
        let seq1 = args[0];
        let seq2 = args[1];
        let mut from_end_opt: Option<bool> = None;
        let mut start1_val: Option<Value> = None;
        let mut end1_seen = false;
        let mut end1_val: Option<Value> = None;
        let mut start2_val: Option<Value> = None;
        let mut end2_seen = false;
        let mut end2_val: Option<Value> = None;
        let mut key_seen = false;
        let mut key_fn: Option<Value> = None;
        let mut test_fn: Option<(Value, bool)> = None;
        for pair in args[2..].as_chunks::<2>().0 {
            match self.designator_str(pair[0]).as_str() {
                "FROM-END" if from_end_opt.is_none() => from_end_opt = Some(pair[1].is_truthy()),
                "START1" if start1_val.is_none() => start1_val = Some(pair[1]),
                "END1" if !end1_seen => {
                    end1_seen = true;
                    end1_val = Some(pair[1]);
                }
                "START2" if start2_val.is_none() => start2_val = Some(pair[1]),
                "END2" if !end2_seen => {
                    end2_seen = true;
                    end2_val = Some(pair[1]);
                }
                "KEY" if !key_seen => {
                    key_seen = true;
                    if !pair[1].is_nil() {
                        key_fn = Some(self.resolve_callable(pair[1])?);
                    }
                }
                "TEST" if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, false));
                    }
                }
                "TEST-NOT" if test_fn.is_none() => {
                    if !pair[1].is_nil() {
                        test_fn = Some((self.resolve_callable(pair[1])?, true));
                    }
                }
                _ => {}
            }
        }
        let from_end = from_end_opt.unwrap_or(false);
        let elems1 = self.sequence_elements(seq1)?;
        let elems2 = self.sequence_elements(seq2)?;
        let (s1, e1) = self.parse_seq_bounds(elems1.len(), start1_val, end1_val, seq1)?;
        let (s2, e2) = self.parse_seq_bounds(elems2.len(), start2_val, end2_val, seq2)?;
        let len1 = e1 - s1;
        let len2 = e2 - s2;
        let min_len = len1.min(len2);
        if !from_end {
            for i in 0..min_len {
                let a = if let Some(kf) = key_fn {
                    self.call_function_fast(kf, &[elems1[s1 + i]])?
                } else {
                    elems1[s1 + i]
                };
                let b = if let Some(kf) = key_fn {
                    self.call_function_fast(kf, &[elems2[s2 + i]])?
                } else {
                    elems2[s2 + i]
                };
                let eq = if let Some((tf, inv)) = test_fn {
                    let m = self.call_function_fast(tf, &[a, b])?.is_truthy();
                    if inv { !m } else { m }
                } else {
                    self.values_eql(a, b)
                };
                if !eq {
                    return Ok(Value::from_fixnum((s1 + i) as i64));
                }
            }
            if len1 != len2 {
                Ok(Value::from_fixnum((s1 + min_len) as i64))
            } else {
                Ok(Value::NIL)
            }
        } else {
            for i in 0..min_len {
                let a = if let Some(kf) = key_fn {
                    self.call_function_fast(kf, &[elems1[e1 - 1 - i]])?
                } else {
                    elems1[e1 - 1 - i]
                };
                let b = if let Some(kf) = key_fn {
                    self.call_function_fast(kf, &[elems2[e2 - 1 - i]])?
                } else {
                    elems2[e2 - 1 - i]
                };
                let eq = if let Some((tf, inv)) = test_fn {
                    let m = self.call_function_fast(tf, &[a, b])?.is_truthy();
                    if inv { !m } else { m }
                } else {
                    self.values_eql(a, b)
                };
                if !eq {
                    self.clear_stale_mv();
                    return Ok(Value::from_fixnum((e1 - i) as i64));
                }
            }
            self.clear_stale_mv();
            if len1 != len2 {
                Ok(Value::from_fixnum((e1 - min_len) as i64))
            } else {
                Ok(Value::NIL)
            }
        }
    }

    fn eval_seq_merge(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.len() < 4 || !(args.len() - 4).is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "MERGE requires result-type, seq1, seq2, predicate, and optional :KEY",
                Value::NIL,
            ));
        }
        self.validate_keyword_args(&args[4..], &["KEY"])?;
        let result_type = args[0];
        let rt_ok = if let Some(sr) = result_type.as_symbol_raw() {
            !matches!(self.heap.symbols.name(SymbolId(sr)), "SEQUENCE" | "FIXNUM" | "INTEGER" | "SYMBOL" | "NUMBER" | "T" | "ATOM")
        } else {
            true
        };
        if !rt_ok {
            return Err(self.make_error(
                "TYPE-ERROR",
                "MERGE result-type is not a valid concrete sequence type",
                result_type,
            ));
        }
        let elems1 = self.sequence_elements(args[1])?;
        let elems2 = self.sequence_elements(args[2])?;
        let pred = self.resolve_callable(args[3])?;
        let mut key_fn: Option<Value> = None;
        for pair in args[4..].as_chunks::<2>().0 {
            if self.designator_str(pair[0]) == "KEY" && !pair[1].is_nil() {
                key_fn = Some(self.resolve_callable(pair[1])?);
            }
        }
        let mut out = Vec::with_capacity(elems1.len() + elems2.len());
        let mut i = 0usize;
        let mut j = 0usize;
        while i < elems1.len() && j < elems2.len() {
            let ka = if let Some(kf) = key_fn {
                self.call_function_fast(kf, &[elems1[i]])?
            } else {
                elems1[i]
            };
            let kb = if let Some(kf) = key_fn {
                self.call_function_fast(kf, &[elems2[j]])?
            } else {
                elems2[j]
            };
            if self.call_function_fast(pred, &[kb, ka])?.is_truthy() {
                out.push(elems2[j]);
                j += 1;
            } else {
                out.push(elems1[i]);
                i += 1;
            }
        }
        out.extend_from_slice(&elems1[i..]);
        out.extend_from_slice(&elems2[j..]);
        self.clear_stale_mv();
        self.build_seq_of_type(result_type, out)
    }

    fn eval_seq_map_into(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "MAP-INTO requires result-sequence and function",
                Value::NIL,
            ));
        }
        let res = args[0];
        let func = self.resolve_callable(args[1])?;
        let inputs: Vec<Vec<Value>> = args[2..]
            .iter()
            .map(|&s| self.sequence_elements(s))
            .collect::<Result<Vec<_>, _>>()?;
        let min_in = if inputs.is_empty() {
            usize::MAX
        } else {
            inputs.iter().map(Vec::len).min().unwrap_or(0)
        };
        if res.is_list() {
            let mut cur = res;
            let mut idx = 0usize;
            let mut call_args = Vec::with_capacity(inputs.len());
            while idx < min_in
                && let Some(cid) = cur.as_cons()
            {
                call_args.clear();
                for seq in &inputs {
                    call_args.push(seq[idx]);
                }
                let val = self.call_function_fast(func, &call_args)?;
                self.heap.conses.set_car(cid, val);
                cur = self.heap.conses.cdr(cid);
                idx += 1;
            }
            self.clear_stale_mv();
            return Ok(res);
        }
        if self.is_non_seq_object(res) {
            return Err(self.make_error("TYPE-ERROR", "Expected SEQUENCE", res));
        }
        let has_fp = self.heap.vector_fill_pointer(res).is_some();
        let cap = if has_fp {
            self.heap.vector_total_size(res).unwrap_or(0)
        } else if self.heap.is_str(res) {
            self.heap
                .vector_active_len(res)
                .or_else(|| self.heap.with_str(res, |s| s.chars().count()))
                .unwrap_or(0)
        } else if res.as_vector().is_some()
            && self.heap.vector_dimensions(res).is_none_or(|d| d.len() == 1)
        {
            self.heap.vector_total_size(res).unwrap_or(0)
        } else {
            return Err(self.make_error(
                "TYPE-ERROR",
                "MAP-INTO expects a SEQUENCE result",
                res,
            ));
        };
        let count = cap.min(min_in);
        if has_fp {
            let _ = self.heap.set_vector_fill_pointer(res, count);
        }
        let mut call_args = Vec::with_capacity(inputs.len());
        for i in 0..count {
            call_args.clear();
            for seq in &inputs {
                call_args.push(seq[i]);
            }
            let val = self.call_function_fast(func, &call_args)?;
            self.write_array_elem(res, i, val, res)?;
        }
        Ok(res)
    }

    #[allow(dead_code)]
    fn eval_unary_float_math(
        &mut self,
        args: &[Value],
        name: &str,
        op: fn(f64) -> f64,
    ) -> Result<Value, crate::ControlSignal> {
        if args.len() != 1 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                &format!("{name} requires 1 argument"),
                Value::NIL,
            ));
        }
        let v = args[0];
        let x = self.num_to_f64(v)?;
        let res = op(x);
        if self.heap.get_double_f64(v).is_some() {
            Ok(self.heap.alloc_f64(res))
        } else {
            Ok(Value::from_f32(res as f32))
        }
    }

    fn eval_float_round(
        &mut self,
        args: &[Value],
        mode: u8,
    ) -> Result<Value, crate::ControlSignal> {
        if args.is_empty() || args.len() > 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "FFLOOR/FCEILING/FTRUNCATE/FROUND requires 1 or 2 arguments",
                Value::NIL,
            ));
        }
        let a_val = args[0];
        let b_val = args.get(1).copied().unwrap_or_else(|| Value::from_fixnum(1));
        let (q_int, rv) = match mode {
            0 => crate::real_div_rem::<0>(self, a_val, b_val)?,
            1 => crate::real_div_rem::<1>(self, a_val, b_val)?,
            2 => crate::real_div_rem::<2>(self, a_val, b_val)?,
            _ => crate::real_div_rem::<3>(self, a_val, b_val)?,
        };
        let q = self.num_to_f64(q_int)?;
        let is_double = self.heap.get_double_f64(a_val).is_some()
            || self.heap.get_double_f64(b_val).is_some();
        let qv = if is_double {
            self.heap.alloc_f64(q)
        } else {
            Value::from_f32(q as f32)
        };
        self.multiple_values = vec![qv, rv];
        Ok(qv)
    }

    fn read_binary_int_from_stream(&mut self, s_idx: usize) -> Option<Value> {
        let (signed, bits) = self
            .file_stream_elem_types
            .get(&(s_idx as u32))
            .copied()
            .unwrap_or((false, 8));
        let nbytes = (bits.div_ceil(8).max(1)) as usize;
        let mut raw = Vec::with_capacity(nbytes);
        if let rucl_core::SpecializedVector::String(buf) = &mut self.heap.vectors[s_idx] {
            let mut drain_len = 0usize;
            for ch in buf.chars().take(nbytes) {
                raw.push((ch as u32 & 0xFF) as u8);
                drain_len += ch.len_utf8();
            }
            if raw.len() == nbytes {
                buf.drain(..drain_len);
            } else {
                raw.clear();
            }
        }
        if raw.len() != nbytes {
            return None;
        }
        if nbytes <= 8 {
            let mut acc: u64 = 0;
            for &b in &raw {
                acc = (acc << 8) | u64::from(b);
            }
            if signed {
                let shift = 64 - (nbytes * 8);
                let sval = ((acc << shift) as i64) >> shift;
                if (Value::MOST_NEGATIVE_FIXNUM..=Value::MOST_POSITIVE_FIXNUM).contains(&sval) {
                    return Some(Value::from_fixnum(sval));
                }
                return Some(self.heap.alloc_bigint(rucl_core::BigInt::from_i64(sval)));
            }
            if acc <= Value::MOST_POSITIVE_FIXNUM as u64 {
                return Some(Value::from_fixnum(acc as i64));
            }
            return Some(self.heap.alloc_bigint(rucl_core::BigInt::from_u64(acc)));
        }
        let mut bi = rucl_core::BigInt::from_i64(0);
        for &b in &raw {
            bi = bi
                .shl_bits(8)
                .add(&rucl_core::BigInt::from_i64(i64::from(b)));
        }
        if signed && (raw[0] & 0x80) != 0 {
            let modulus = rucl_core::BigInt::from_i64(1).shl_bits((nbytes * 8) as u32);
            bi = bi.sub(&modulus);
        }
        Some(self.heap.alloc_bigint(bi))
    }

    pub(crate) fn write_binary_int_to_stream(
        &mut self,
        idx: u32,
        val: Value,
    ) -> Result<(), crate::ControlSignal> {
        let int_val = if let Some(n) = val.as_fixnum() {
            rucl_core::BigInt::from_i64(n)
        } else if let Some(bi) = self.heap.get_bigint(val) {
            bi.clone()
        } else {
            return Err(self.make_error("TYPE-ERROR", "Expected INTEGER for binary stream", val));
        };
        let (_signed, bits) = self
            .file_stream_elem_types
            .get(&idx)
            .copied()
            .unwrap_or((false, 8));
        let nbytes = (bits.div_ceil(8).max(1)) as usize;
        let mut bytes = vec![0u8; nbytes];
        if nbytes <= 8
            && let Some(v) = int_val.to_i64()
        {
            let u = v as u64;
            for (i, slot) in bytes.iter_mut().enumerate() {
                let shift = (nbytes - 1 - i) * 8;
                *slot = ((u >> shift) & 0xFF) as u8;
            }
        } else {
            let mut v = if int_val.is_negative() {
                rucl_core::BigInt::from_i64(1)
                    .shl_bits((nbytes * 8) as u32)
                    .add(&int_val)
            } else {
                int_val
            };
            let mask255 = rucl_core::BigInt::from_i64(0xFF);
            for i in (0..nbytes).rev() {
                let lo = v.bitand(&mask255).to_i64().unwrap_or(0) as u8;
                bytes[i] = lo;
                v = v.shr_bits(8);
            }
        }
        if let Some(rucl_core::SpecializedVector::String(buf)) =
            self.heap.vectors.get_mut(idx as usize)
        {
            for b in bytes {
                buf.push(char::from(b));
            }
            if self.file_streams.contains_key(&idx) {
                self.file_stream_dirty.insert(idx);
            }
        }
        Ok(())
    }

    fn eval_write_sequence(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "WRITE-SEQUENCE requires sequence, stream, and optional :START/:END",
                Value::NIL,
            ));
        }
        self.validate_keyword_args(&args[2..], &["START", "END"])?;
        let seq = args[0];
        let stream = args[1];
        if !self.is_stream_value(stream) || !self.is_output_stream(stream) {
            return Err(self.make_error("TYPE-ERROR", "Expected output STREAM", stream));
        }
        let mut start_val: Option<Value> = None;
        let mut end_val: Option<Value> = None;
        for pair in args[2..].as_chunks::<2>().0 {
            match self.designator_str(pair[0]).as_str() {
                "START" if start_val.is_none() => start_val = Some(pair[1]),
                "END" if end_val.is_none() => end_val = Some(pair[1]),
                _ => {}
            }
        }
        let elems = self.sequence_elements(seq)?;
        let (start, end) = self.parse_seq_bounds(elems.len(), start_val, end_val, seq)?;
        let target = self.resolve_stream_target(stream, true);
        if let Some((1, idx)) = target.as_vector()
            && self.file_stream_elem_types.contains_key(&idx)
        {
            for &v in &elems[start..end] {
                self.write_binary_int_to_stream(idx, v)?;
            }
            return Ok(seq);
        }
        let mut out = String::new();
        for &v in &elems[start..end] {
            if let Some(ch) = v.as_char() {
                out.push(ch);
            } else {
                out.push_str(&self.heap.princ(v));
            }
        }
        self.write_str_to_stream(Some(stream), &out);
        Ok(seq)
    }

    fn eval_read_sequence(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.len() < 2 || !(args.len() - 2).is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "READ-SEQUENCE requires sequence, stream, and optional :START/:END",
                Value::NIL,
            ));
        }
        self.validate_keyword_args(&args[2..], &["START", "END"])?;
        let seq = args[0];
        let stream = args[1];
        let mut start_val: Option<Value> = None;
        let mut end_val: Option<Value> = None;
        for pair in args[2..].as_chunks::<2>().0 {
            match self.designator_str(pair[0]).as_str() {
                "START" if start_val.is_none() => start_val = Some(pair[1]),
                "END" if end_val.is_none() => end_val = Some(pair[1]),
                _ => {}
            }
        }
        let len = self.sequence_elements(seq)?.len();
        let (start, end) = self.parse_seq_bounds(len, start_val, end_val, seq)?;
        let need = end - start;
        let mut read_vals: Vec<Value> = Vec::with_capacity(need);
        while read_vals.len() < need {
            let rem = need - read_vals.len();
            let Some(s_idx) = self.resolve_input_stream_idx(stream)? else {
                break;
            };
            let before = read_vals.len();
            if self.file_stream_elem_types.contains_key(&(s_idx as u32)) {
                for _ in 0..rem {
                    match self.read_binary_int_from_stream(s_idx) {
                        Some(v) => {
                            self.echo_byte_for_stream(stream, v)?;
                            read_vals.push(v);
                        }
                        None => break,
                    }
                }
            } else {
                let mut chunk = String::new();
                if let rucl_core::SpecializedVector::String(buf) = &mut self.heap.vectors[s_idx] {
                    let mut drain_bytes = 0usize;
                    for ch in buf.chars().take(rem) {
                        chunk.push(ch);
                        read_vals.push(Value::from_char(ch));
                        drain_bytes += ch.len_utf8();
                    }
                    buf.drain(..drain_bytes);
                }
                if !chunk.is_empty() {
                    self.echo_str_for_stream(stream, &chunk);
                }
            }
            if read_vals.len() == before {
                break;
            }
        }
        let count = read_vals.len();
        if seq.is_list() {
            let mut cur = seq;
            let mut idx = 0usize;
            while idx < start + count
                && let Some(cid) = cur.as_cons()
            {
                if idx >= start {
                    self.heap.conses.set_car(cid, read_vals[idx - start]);
                }
                cur = self.heap.conses.cdr(cid);
                idx += 1;
            }
        } else {
            for (offset, val) in read_vals.into_iter().enumerate() {
                let _ = self.write_array_elem(seq, start + offset, val, seq);
            }
        }
        Ok(Value::from_fixnum((start + count) as i64))
    }

    fn eval_apropos(
        &mut self,
        args: &[Value],
        want_list: bool,
    ) -> Result<Value, crate::ControlSignal> {
        if args.is_empty() || args.len() > 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "APROPOS/APROPOS-LIST requires 1 or 2 arguments",
                Value::NIL,
            ));
        }
        let needle = self.string_designator_exact(args[0])?;
        let pkg_filter = match args.get(1) {
            None | Some(&Value::NIL) => None,
            Some(&p) => {
                let Some(pid) = self.resolve_package_id(p) else {
                    return Err(self.make_error(
                        "PACKAGE-ERROR",
                        &format!("Package {} not found", self.heap.prin1(p)),
                        p,
                    ));
                };
                Some(pid)
            }
        };
        let ids = if let Some(pid) = pkg_filter {
            self.heap.symbols.package_symbols(pid)
        } else {
            self.heap.symbols.all_interned_symbols()
        };
        let mut matched = Vec::new();
        for sid in ids {
            if self.heap.symbols.name(sid).contains(&needle) {
                matched.push(Value::from_symbol_raw(sid.0));
            }
        }
        if want_list {
            Ok(self.heap.list(&matched))
        } else {
            for &sym_val in &matched {
                let line = format!("{}\n", self.heap.prin1(sym_val));
                self.write_str_to_stream(None, &line);
            }
            Ok(Value::NIL)
        }
    }

    fn eval_decode_universal_time(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.is_empty() || args.len() > 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DECODE-UNIVERSAL-TIME requires 1 or 2 arguments",
                Value::NIL,
            ));
        }
        let ut = args[0]
            .as_fixnum()
            .or_else(|| self.heap.get_bigint(args[0]).and_then(|b| b.to_i64()))
            .filter(|&n| n >= 0)
            .ok_or_else(|| {
                self.make_error("TYPE-ERROR", "Expected non-negative universal time", args[0])
            })?;
        let (tz_val, tz_secs) = match args.get(1) {
            None | Some(&Value::NIL) => (Value::from_fixnum(0), 0_i64),
            Some(&tv) => {
                let f = self.num_to_f64(tv)?;
                (tv, (f * 3600.0).round() as i64)
            }
        };
        let local_ut = ut - tz_secs;
        let unix_secs = local_ut - 2_208_988_800;
        let days_since_unix = unix_secs.div_euclid(86_400);
        let rem_secs = unix_secs.rem_euclid(86_400);
        let hour = rem_secs / 3600;
        let minute = (rem_secs % 3600) / 60;
        let second = rem_secs % 60;
        let dow = (days_since_unix + 3).rem_euclid(7);
        let z = days_since_unix + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = mp + if mp < 10 { 3 } else { -9 };
        let year = y + i64::from(month <= 2);
        let sec_v = Value::from_fixnum(second);
        let min_v = Value::from_fixnum(minute);
        let hr_v = Value::from_fixnum(hour);
        let d_v = Value::from_fixnum(day);
        let m_v = Value::from_fixnum(month);
        let y_v = Value::from_fixnum(year);
        let dow_v = Value::from_fixnum(dow);
        let dst_v = Value::NIL;
        self.multiple_values = vec![sec_v, min_v, hr_v, d_v, m_v, y_v, dow_v, dst_v, tz_val];
        Ok(sec_v)
    }

    fn eval_encode_universal_time(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.len() < 6 || args.len() > 7 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "ENCODE-UNIVERSAL-TIME requires 6 or 7 arguments",
                Value::NIL,
            ));
        }
        let sec = args[0]
            .as_fixnum()
            .filter(|&n| (0..=59).contains(&n))
            .ok_or_else(|| self.make_error("TYPE-ERROR", "Invalid second", args[0]))?;
        let min = args[1]
            .as_fixnum()
            .filter(|&n| (0..=59).contains(&n))
            .ok_or_else(|| self.make_error("TYPE-ERROR", "Invalid minute", args[1]))?;
        let hour = args[2]
            .as_fixnum()
            .filter(|&n| (0..=23).contains(&n))
            .ok_or_else(|| self.make_error("TYPE-ERROR", "Invalid hour", args[2]))?;
        let day = args[3]
            .as_fixnum()
            .filter(|&n| (1..=31).contains(&n))
            .ok_or_else(|| self.make_error("TYPE-ERROR", "Invalid date", args[3]))?;
        let month = args[4]
            .as_fixnum()
            .filter(|&n| (1..=12).contains(&n))
            .ok_or_else(|| self.make_error("TYPE-ERROR", "Invalid month", args[4]))?;
        let raw_year = args[5]
            .as_fixnum()
            .ok_or_else(|| self.make_error("TYPE-ERROR", "Invalid year", args[5]))?;
        let year = if (0..100).contains(&raw_year) {
            if raw_year < 77 {
                raw_year + 2000
            } else {
                raw_year + 1900
            }
        } else {
            raw_year
        };
        let tz_secs = match args.get(6) {
            None | Some(&Value::NIL) => 0_i64,
            Some(&tv) => (self.num_to_f64(tv)? * 3600.0).round() as i64,
        };
        let y = year - i64::from(month <= 2);
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        let local_ut = days * 86_400 + hour * 3600 + min * 60 + sec + 2_208_988_800;
        let ut = local_ut + tz_secs;
        Ok(self.heap.alloc_int(i128::from(ut)))
    }

    pub(crate) fn prune_cl_exports(&mut self) {
        let cl_pkg = self.heap.symbols.cl_pkg;
        let allowed: std::collections::HashSet<&'static str> =
            ANSI_CL_978_SYMBOLS.iter().copied().collect();
        let ext_syms = self.heap.symbols.package_external_symbols(cl_pkg);
        let cl_user_pkg = self.heap.symbols.cl_user_pkg;
        for sym_id in ext_syms {
            let name = self.heap.symbols.name(sym_id).to_string();
            if !allowed.contains(name.as_str()) {
                let is_defined_ext = {
                    let entry = self.heap.symbols.get(sym_id);
                    entry.function != Value::UNBOUND
                        || self.heap.symbols.val(sym_id) != Value::UNBOUND
                        || entry.is_macro
                        || entry.is_special
                        || self.class_by_name.contains_key(&sym_id)
                        || self.deftypes.contains_key(&sym_id)
                };
                self.heap.symbols.unexport(cl_pkg, sym_id);
                if is_defined_ext
                    && !name.starts_with("RUCL-")
                    && !name.starts_with('%')
                    && name != "*METHOD-COMBINATIONS*"
                    && name != "ENTRY"
                {
                    self.heap.symbols.import_in(cl_user_pkg, sym_id);
                }
            }
        }
    }

    pub(crate) fn wildcard_match(pat: &str, text: &str) -> bool {
        let p: Vec<char> = pat.chars().collect();
        let t: Vec<char> = text.chars().collect();
        let (mut pi, mut ti) = (0usize, 0usize);
        let mut star_pi: Option<usize> = None;
        let mut star_ti = 0usize;
        while ti < t.len() {
            if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
                pi += 1;
                ti += 1;
            } else if pi < p.len() && p[pi] == '*' {
                star_pi = Some(pi);
                pi += 1;
                star_ti = ti;
            } else if let Some(sp) = star_pi {
                pi = sp + 1;
                star_ti += 1;
                ti = star_ti;
            } else {
                return false;
            }
        }
        while pi < p.len() && p[pi] == '*' {
            pi += 1;
        }
        pi == p.len()
    }

    pub(crate) fn pathspec_raw_str(&self, val: Value) -> Result<String, crate::ControlSignal> {
        if let Some(s) = self.pathname_to_namestring(val) {
            return Ok(s);
        }
        if self.is_real_str(val)
            && let Some(s) = self.heap.get_str(val)
        {
            return Ok(s);
        }
        if let Some((1, idx)) = val.as_vector()
            && let Some((path, _)) = self.file_streams.get(&idx)
        {
            return Ok(path.to_string_lossy().into_owned());
        }
        Err(self.make_error("TYPE-ERROR", "Expected pathname designator", val))
    }

    pub(crate) fn resolve_pathspec_str(&mut self, val: Value) -> Result<String, crate::ControlSignal> {
        let pn = self.pathname_from_designator(val)?;
        let phys = if self.is_logical_pathname_val(pn) {
            self.translate_logical_pathname_val(pn)?
        } else {
            pn
        };
        Ok(self.pathname_to_namestring(phys).unwrap_or_default())
    }

    pub(crate) fn flush_file_stream(&mut self, idx: u32) {
        self.file_stream_dirty.remove(&idx);
        if let Some((path, write_on_close)) = self.file_streams.get(&idx).cloned()
            && write_on_close
            && let Some(rucl_core::SpecializedVector::String(content)) =
                self.heap.vectors.get(idx as usize)
        {
            let is_overwrite = self.file_stream_overwrite.contains(&idx);
            let write_bytes = |bytes: &[u8]| {
                if is_overwrite
                    && let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&path)
                {
                    use std::io::Write;
                    let _ = f.write_all(bytes);
                    return;
                }
                let _ = std::fs::write(&path, bytes);
            };
            if self.file_stream_elem_types.contains_key(&idx) {
                let raw: Vec<u8> = content.chars().map(|c| (c as u32 & 0xFF) as u8).collect();
                write_bytes(&raw);
            } else {
                write_bytes(content.as_bytes());
            }
        }
    }

    fn parse_binary_stream_element_type(&self, spec: Value) -> Option<(bool, u32)> {
        if let Some(sr) = spec.as_symbol_raw() {
            return match self.heap.symbols.name(SymbolId(sr)) {
                "BIT" | "UNSIGNED-BYTE" => Some((false, 8)),
                "SIGNED-BYTE" => Some((true, 8)),
                _ => None,
            };
        }
        if let Ok(parts) = self.heap.list_to_vec(spec)
            && let Some(h) = parts.first().and_then(|v| v.as_symbol_raw())
        {
            let name = self.heap.symbols.name(SymbolId(h));
            match name {
                "UNSIGNED-BYTE" => {
                    let bits = parts
                        .get(1)
                        .and_then(|v| v.as_fixnum())
                        .filter(|&n| n > 0)
                        .map_or(8u32, |n| (n as u32).div_ceil(8) * 8);
                    return Some((false, bits));
                }
                "SIGNED-BYTE" => {
                    let bits = parts
                        .get(1)
                        .and_then(|v| v.as_fixnum())
                        .filter(|&n| n > 0)
                        .map_or(8u32, |n| (n as u32).div_ceil(8) * 8);
                    return Some((true, bits));
                }
                "MOD" => {
                    if let Some(n) = parts.get(1).and_then(|v| v.as_fixnum())
                        && n > 0
                    {
                        let bits = (64 - (n as u64 - 1).leading_zeros()).max(1).div_ceil(8) * 8;
                        return Some((false, bits));
                    }
                    return Some((false, 8));
                }
                "INTEGER" => {
                    if let Some((Some(lo), Some(hi))) = self.type_spec_int_interval(spec) {
                        let signed = lo.is_negative();
                        let max_mag = if signed {
                            let lo_abs = lo.abs().sub(&rucl_core::BigInt::from_i64(1));
                            if lo_abs > hi { lo_abs } else { hi }
                        } else {
                            hi
                        };
                        let mut bits = max_mag.bit_length().max(1);
                        if signed {
                            bits += 1;
                        }
                        return Some((signed, bits.div_ceil(8) * 8));
                    }
                    return Some((true, 64));
                }
                "OR" => {
                    let mut signed = false;
                    let mut max_bits = 0u32;
                    for &sub in &parts[1..] {
                        let (s, b) = self.parse_binary_stream_element_type(sub)?;
                        signed |= s;
                        max_bits = max_bits.max(b);
                    }
                    if max_bits > 0 {
                        return Some((signed, max_bits));
                    }
                }
                _ => {}
            }
        }
        None
    }

    pub(crate) fn eval_open(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.is_empty() || !(args.len() - 1).is_multiple_of(2) {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "OPEN requires filespec and keyword pairs",
                Value::NIL,
            ));
        }
        let orig_pn = self.pathname_from_designator(args[0])?;
        let path_str = self.resolve_pathspec_str(orig_pn)?;
        if path_str.contains('*') || path_str.contains('?') {
            return Err(self.make_error(
                "FILE-ERROR",
                "Wildcard pathnames are not allowed in OPEN",
                orig_pn,
            ));
        }
        self.validate_keyword_args(
            &args[1..],
            &[
                "DIRECTION",
                "ELEMENT-TYPE",
                "IF-EXISTS",
                "IF-DOES-NOT-EXIST",
                "EXTERNAL-FORMAT",
            ],
        )?;
        let resolved = self.resolve_default_pathname(std::path::Path::new(&path_str));
        let mut direction_opt: Option<String> = None;
        let mut if_exists: Option<String> = None;
        let mut if_dne: Option<String> = None;
        let mut elem_type_opt: Option<Value> = None;
        let mut ext_fmt: Option<Value> = None;
        for pair in args[1..].as_chunks::<2>().0 {
            match self.designator_str(pair[0]).as_str() {
                "DIRECTION" if direction_opt.is_none() => {
                    direction_opt = Some(self.designator_str(pair[1]));
                }
                "IF-EXISTS" if if_exists.is_none() => {
                    if pair[1].is_nil() {
                        if_exists = Some("NIL".to_string());
                    } else {
                        if_exists = Some(self.designator_str(pair[1]));
                    }
                }
                "IF-DOES-NOT-EXIST" if if_dne.is_none() => {
                    if pair[1].is_nil() {
                        if_dne = Some("NIL".to_string());
                    } else {
                        if_dne = Some(self.designator_str(pair[1]));
                    }
                }
                "ELEMENT-TYPE" if elem_type_opt.is_none() => {
                    elem_type_opt = Some(pair[1]);
                }
                "EXTERNAL-FORMAT" if ext_fmt.is_none() => {
                    ext_fmt = Some(pair[1]);
                }
                _ => {}
            }
        }
        let bin_elem_type = elem_type_opt.and_then(|et| self.parse_binary_stream_element_type(et));
        let is_binary = bin_elem_type.is_some();
        if let Some(ef) = ext_fmt {
            let ef_name = ef
                .as_symbol_raw()
                .map(|s| self.heap.symbols.name(SymbolId(s)));
            if !matches!(
                ef_name,
                Some("DEFAULT" | "UTF-8" | "UTF8" | "LATIN-1" | "LATIN1" | "ISO-8859-1" | "ASCII")
            ) {
                return Err(self.make_error(
                    "ERROR",
                    "Unsupported :EXTERNAL-FORMAT in OPEN",
                    ef,
                ));
            }
        }
        let direction = direction_opt.unwrap_or_else(|| "INPUT".to_string());
        if !matches!(direction.as_str(), "INPUT" | "OUTPUT" | "IO" | "PROBE") {
            return Err(self.make_error("TYPE-ERROR", "Invalid :DIRECTION in OPEN", args[0]));
        }
        if let Some(ref ie) = if_exists
            && !matches!(
                ie.as_str(),
                "NIL" | "ERROR" | "NEW-VERSION" | "RENAME" | "RENAME-AND-DELETE" | "OVERWRITE" | "APPEND" | "SUPERSEDE"
            )
        {
            return Err(self.make_error("TYPE-ERROR", "Invalid :IF-EXISTS in OPEN", args[0]));
        }
        if let Some(ref id) = if_dne
            && !matches!(id.as_str(), "NIL" | "ERROR" | "CREATE")
        {
            return Err(self.make_error("TYPE-ERROR", "Invalid :IF-DOES-NOT-EXIST in OPEN", args[0]));
        }
        let eff_dne = if_dne.unwrap_or_else(|| match direction.as_str() {
            "PROBE" => "NIL".to_string(),
            "OUTPUT" | "IO" if if_exists.as_deref() != Some("OVERWRITE") && if_exists.as_deref() != Some("APPEND") => "CREATE".to_string(),
            _ => "ERROR".to_string(),
        });
        let eff_exists = if_exists.unwrap_or_else(|| "NEW-VERSION".to_string());

        let decode_bytes = |bytes: Vec<u8>| -> String {
            if !is_binary
                && let Ok(text) = String::from_utf8(bytes.clone())
            {
                return text;
            }
            bytes.into_iter().map(char::from).collect()
        };

        if direction == "PROBE" {
            if resolved.exists() {
                let idx = self.heap.vectors.len() as u32;
                self.heap
                    .vectors
                    .push(rucl_core::SpecializedVector::String(String::new()));
                self.string_stream_modes.insert(idx, 3);
                self.file_streams.insert(idx, (resolved, false));
                self.file_stream_pathnames.insert(idx, orig_pn);
                if let Some(bt) = bin_elem_type {
                    self.file_stream_elem_types.insert(idx, bt);
                }
                return Ok(Value::from_vector(1, idx));
            }
            if eff_dne == "CREATE" {
                std::fs::write(&resolved, b"").map_err(|e| {
                    self.make_error("FILE-ERROR", &e.to_string(), orig_pn)
                })?;
                let idx = self.heap.vectors.len() as u32;
                self.heap
                    .vectors
                    .push(rucl_core::SpecializedVector::String(String::new()));
                self.string_stream_modes.insert(idx, 3);
                self.file_streams.insert(idx, (resolved, false));
                self.file_stream_pathnames.insert(idx, orig_pn);
                if let Some(bt) = bin_elem_type {
                    self.file_stream_elem_types.insert(idx, bt);
                }
                return Ok(Value::from_vector(1, idx));
            }
            if eff_dne == "ERROR" {
                return Err(self.make_error("FILE-ERROR", "File does not exist", orig_pn));
            }
            return Ok(Value::NIL);
        }

        if direction == "INPUT" {
            if !resolved.exists() {
                match eff_dne.as_str() {
                    "NIL" => return Ok(Value::NIL),
                    "CREATE" => {
                        std::fs::write(&resolved, b"").map_err(|e| {
                            self.make_error("FILE-ERROR", &e.to_string(), orig_pn)
                        })?;
                    }
                    _ => {
                        return Err(self.make_error("FILE-ERROR", "File does not exist", orig_pn));
                    }
                }
            }
            let bytes = std::fs::read(&resolved)
                .map_err(|e| self.make_error("FILE-ERROR", &e.to_string(), orig_pn))?;
            let content = decode_bytes(bytes);
            let idx = self.heap.vectors.len() as u32;
            self.heap
                .vectors
                .push(rucl_core::SpecializedVector::String(content));
            self.string_stream_modes.insert(idx, 1);
            self.file_streams.insert(idx, (resolved, false));
            self.file_stream_pathnames.insert(idx, orig_pn);
            if let Some(bt) = bin_elem_type {
                self.file_stream_elem_types.insert(idx, bt);
            }
            return Ok(Value::from_vector(1, idx));
        }

        // `OUTPUT` or `IO`
        let exists = resolved.exists();
        if exists {
            match eff_exists.as_str() {
                "NIL" => return Ok(Value::NIL),
                "ERROR" => return Err(self.make_error("FILE-ERROR", "File already exists", orig_pn)),
                _ => {}
            }
        } else {
            match eff_dne.as_str() {
                "NIL" => return Ok(Value::NIL),
                "ERROR" => return Err(self.make_error("FILE-ERROR", "File does not exist", orig_pn)),
                _ => {}
            }
        }
        let mut is_overwrite = false;
        let initial_buf = if exists && eff_exists == "APPEND" {
            let bytes = std::fs::read(&resolved).unwrap_or_default();
            decode_bytes(bytes)
        } else if exists && eff_exists == "OVERWRITE" {
            is_overwrite = true;
            String::new()
        } else if exists && eff_exists == "RENAME" {
            let mut bak = resolved.clone();
            bak.set_extension("bak");
            let _ = std::fs::rename(&resolved, &bak);
            std::fs::write(&resolved, b"").map_err(|e| {
                self.make_error("FILE-ERROR", &e.to_string(), orig_pn)
            })?;
            String::new()
        } else if exists && eff_exists == "RENAME-AND-DELETE" {
            let _ = std::fs::remove_file(&resolved);
            std::fs::write(&resolved, b"").map_err(|e| {
                self.make_error("FILE-ERROR", &e.to_string(), orig_pn)
            })?;
            String::new()
        } else if !exists
            || direction == "OUTPUT"
            || eff_exists == "SUPERSEDE"
        {
            std::fs::write(&resolved, b"").map_err(|e| {
                self.make_error("FILE-ERROR", &e.to_string(), orig_pn)
            })?;
            String::new()
        } else {
            let bytes = std::fs::read(&resolved).unwrap_or_default();
            decode_bytes(bytes)
        };
        let mode = if direction == "IO" { 4 } else { 2 };
        let idx = self.heap.vectors.len() as u32;
        self.heap
            .vectors
            .push(rucl_core::SpecializedVector::String(initial_buf));
        self.string_stream_modes.insert(idx, mode);
        self.file_streams.insert(idx, (resolved, true));
        self.file_stream_pathnames.insert(idx, orig_pn);
        if is_overwrite {
            self.file_stream_overwrite.insert(idx);
        }
        if let Some(bt) = bin_elem_type {
            self.file_stream_elem_types.insert(idx, bt);
        }
        Ok(Value::from_vector(1, idx))
    }

    fn eval_file_position(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.is_empty() || args.len() > 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "FILE-POSITION requires 1 or 2 arguments",
                Value::NIL,
            ));
        }
        let stream = args[0];
        if self.stream_compound_kind(stream) == Some("SYNONYM") {
            let target = self.resolve_stream_target(stream, false);
            return if args.len() == 2 {
                self.eval_file_position(&[target, args[1]])
            } else {
                self.eval_file_position(&[target])
            };
        }
        if self.stream_compound_kind(stream) == Some("BROADCAST")
            && let Some((_, v_idx)) = stream.as_vector()
            && let rucl_core::SpecializedVector::General(items) =
                &self.heap.vectors[v_idx as usize]
            && let Some(&list_v) = items.get(2)
        {
            let subs = self.heap.list_to_vec(list_v).unwrap_or_default();
            if let Some(&last_sub) = subs.last() {
                return if args.len() == 2 {
                    self.eval_file_position(&[last_sub, args[1]])
                } else {
                    self.eval_file_position(&[last_sub])
                };
            }
            return Ok(Value::from_fixnum(0));
        }
        let Some((1, idx)) = stream.as_vector() else {
            return Err(self.make_error("TYPE-ERROR", "Expected a STREAM in FILE-POSITION", stream));
        };
        let Some(&mode) = self.string_stream_modes.get(&idx) else {
            return Err(self.make_error("TYPE-ERROR", "Expected a STREAM in FILE-POSITION", stream));
        };
        let file_meta = self.file_streams.get(&idx).cloned();
        let elem_bytes = self
            .file_stream_elem_types
            .get(&idx)
            .map_or(1usize, |&(_, bits)| (bits.div_ceil(8).max(1)) as usize);
        let is_bin = self.file_stream_elem_types.contains_key(&idx);
        let buf_len = match self.heap.vectors.get(idx as usize) {
            Some(rucl_core::SpecializedVector::String(s)) => {
                if is_bin { s.chars().count() } else { s.len() }
            }
            _ => 0,
        };
        if args.len() == 1 {
            let pos = if let Some((ref path, _)) = file_meta {
                if mode == 2 {
                    buf_len
                } else if mode == 1 || mode == 4 {
                    let disk_len = std::fs::metadata(path).map_or(0, |m| m.len() as usize);
                    disk_len.saturating_sub(buf_len)
                } else {
                    0
                }
            } else if mode == 2 {
                buf_len
            } else {
                0
            };
            let logical_pos = if is_bin { pos / elem_bytes } else { pos };
            return Ok(Value::from_fixnum(logical_pos as i64));
        }
        let spec = args[1];
        let target_opt: Option<usize> = if spec.is_nil() {
            return Err(self.make_error("TYPE-ERROR", "Invalid position-spec", spec));
        } else if let Some(sr) = spec.as_symbol_raw() {
            match self.heap.symbols.name(SymbolId(sr)) {
                "START" => Some(0),
                "END" => None,
                _ => return Err(self.make_error("TYPE-ERROR", "Invalid position-spec", spec)),
            }
        } else if let Some(k) = spec.as_fixnum().filter(|&n| n >= 0) {
            Some(k as usize)
        } else {
            return Err(self.make_error("TYPE-ERROR", "Expected position-spec", spec));
        };

        if let Some((ref path, _)) = file_meta
            && (mode == 1 || mode == 4)
        {
            if mode == 4 && self.file_stream_dirty.contains(&idx) {
                self.flush_file_stream(idx);
                self.file_stream_overwrite.remove(&idx);
            }
            let bytes = std::fs::read(path)
                .map_err(|e| self.make_error("FILE-ERROR", &e.to_string(), stream))?;
            let rem = if is_bin {
                let byte_count = bytes.len();
                let byte_target = match target_opt {
                    None => byte_count,
                    Some(k) => {
                        let bt = k.saturating_mul(elem_bytes);
                        if bt > byte_count {
                            return Ok(Value::NIL);
                        }
                        bt
                    }
                };
                bytes[byte_target..].iter().copied().map(char::from).collect()
            } else {
                let full = match String::from_utf8(bytes.clone()) {
                    Ok(t) => t,
                    Err(_) => bytes.into_iter().map(char::from).collect(),
                };
                match target_opt {
                    None => String::new(),
                    Some(k) if k > full.len() => return Ok(Value::NIL),
                    Some(k) => {
                        let safe_k = (0..=k)
                            .rev()
                            .find(|&pos| full.is_char_boundary(pos))
                            .unwrap_or(0);
                        full[safe_k..].to_string()
                    }
                }
            };
            if let Some(rucl_core::SpecializedVector::String(buf)) =
                self.heap.vectors.get_mut(idx as usize)
            {
                *buf = rem;
            }
            return Ok(Value::T);
        }
        if mode == 2 {
            if let Some(rucl_core::SpecializedVector::String(buf)) =
                self.heap.vectors.get_mut(idx as usize)
            {
                match target_opt {
                    None => {}
                    Some(0) => buf.clear(),
                    Some(k) if k <= buf.len() => buf.truncate(k),
                    Some(k) => buf.extend(std::iter::repeat_n('\0', k - buf.len())),
                }
            }
            return Ok(Value::T);
        }
        Ok(Value::NIL)
    }

    fn eval_file_length(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.len() != 1 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "FILE-LENGTH requires 1 argument",
                Value::NIL,
            ));
        }
        let stream = args[0];
        if self.stream_compound_kind(stream) == Some("SYNONYM") {
            let target = self.resolve_stream_target(stream, false);
            return self.eval_file_length(&[target]);
        }
        if self.stream_compound_kind(stream) == Some("BROADCAST")
            && let Some((_, v_idx)) = stream.as_vector()
            && let rucl_core::SpecializedVector::General(items) =
                &self.heap.vectors[v_idx as usize]
            && let Some(&list_v) = items.get(2)
        {
            let subs = self.heap.list_to_vec(list_v).unwrap_or_default();
            if let Some(&last_sub) = subs.last() {
                return self.eval_file_length(&[last_sub]);
            }
            return Ok(Value::from_fixnum(0));
        }
        let Some((1, idx)) = stream.as_vector() else {
            return Err(self.make_error("TYPE-ERROR", "Expected a FILE-STREAM", stream));
        };
        let Some((path, _)) = self.file_streams.get(&idx) else {
            return Err(self.make_error("TYPE-ERROR", "Expected a FILE-STREAM", stream));
        };
        let is_bin = self.file_stream_elem_types.contains_key(&idx);
        let elem_bytes = self
            .file_stream_elem_types
            .get(&idx)
            .map_or(1u64, |&(_, bits)| u64::from(bits.div_ceil(8).max(1)));
        let buf_len = match self.heap.vectors.get(idx as usize) {
            Some(rucl_core::SpecializedVector::String(s)) => {
                if is_bin { s.chars().count() as u64 } else { s.len() as u64 }
            }
            _ => 0,
        };
        let disk_len = std::fs::metadata(path).map_or(0, |m| m.len());
        Ok(Value::from_fixnum((disk_len.max(buf_len) / elem_bytes) as i64))
    }

    fn eval_rename_file(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.len() != 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "RENAME-FILE requires 2 arguments",
                Value::NIL,
            ));
        }
        let old_pn = self.pathname_from_designator(args[0])?;
        let new_pn = self.pathname_from_designator(args[1])?;
        let old_s = self.resolve_pathspec_str(old_pn)?;
        if old_s.contains('*') || old_s.contains('?') {
            return Err(self.make_error(
                "FILE-ERROR",
                "Wildcard pathnames are not allowed in RENAME-FILE",
                args[0],
            ));
        }
        let old_ver = self.pathname_slots(old_pn).map(|s| s[5]);
        let def_new_pn = self.merge_pathnames_val(new_pn, Some(old_pn), old_ver)?;
        let new_s = self.resolve_pathspec_str(def_new_pn)?;
        if new_s.contains('*') || new_s.contains('?') {
            return Err(self.make_error(
                "FILE-ERROR",
                "Wildcard pathnames are not allowed in RENAME-FILE",
                args[1],
            ));
        }
        let old_resolved = self.resolve_default_pathname(std::path::Path::new(&old_s));
        let new_resolved = self.resolve_default_pathname(std::path::Path::new(&new_s));
        let old_truename = std::fs::canonicalize(&old_resolved)
            .map_err(|e| self.make_error("FILE-ERROR", &e.to_string(), args[0]))?;
        std::fs::rename(&old_resolved, &new_resolved)
            .map_err(|e| self.make_error("FILE-ERROR", &e.to_string(), args[0]))?;
        let new_truename =
            std::fs::canonicalize(&new_resolved).unwrap_or_else(|_| new_resolved.clone());
        let old_tr = self.parse_pathname_str(&old_truename.to_string_lossy());
        let new_tr = self.parse_pathname_str(&new_truename.to_string_lossy());
        self.multiple_values = vec![def_new_pn, old_tr, new_tr];
        Ok(def_new_pn)
    }

    fn eval_file_author(&mut self, args: &[Value]) -> Result<Value, crate::ControlSignal> {
        if args.len() != 1 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "FILE-AUTHOR requires 1 argument",
                Value::NIL,
            ));
        }
        let s = self.resolve_pathspec_str(args[0])?;
        if s.contains('*') || s.contains('?') {
            return Err(self.make_error(
                "FILE-ERROR",
                "Wildcard pathnames are not allowed in FILE-AUTHOR",
                args[0],
            ));
        }
        let resolved = self.resolve_default_pathname(std::path::Path::new(&s));
        if !resolved.exists() {
            return Err(self.make_error("FILE-ERROR", "File does not exist", args[0]));
        }
        let author = std::env::var("USER").unwrap_or_else(|_| "rucl".to_string());
        Ok(self.heap.alloc_str(&author))
    }
}
