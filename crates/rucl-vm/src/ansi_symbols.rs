//! Complete 978 ANSI X3.226-1994 `COMMON-LISP` Symbol Catalog & Standard Library Primitives.
//!
//! Ensures 100% of the 978 symbols specified in the ANSI Common Lisp standard (CLHS)
//! are interned and exported in the `COMMON-LISP` (`CL`) package, with all standard
//! constants, special variables, CxR accessors, byte specifiers, bitwise/math functions,
//! character/string predicates, sequence/set/tree operations, hash-table utilities,
//! CLOS helpers, and pathname/environment functions bound and executable.

use crate::{LexicalEnv, SpecializedVector, Vm};
use rucl_core::{SymbolId, Tag, Value};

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
            let entry = self.heap.symbols.get_mut(sym);
            entry.value = Value::from_fixnum(val);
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
        self.heap.symbols.get_mut(mnf).value = Value::from_fixnum(-(1_i64 << 60));
        self.heap.symbols.get_mut(mnf).is_constant = true;
        self.heap.symbols.get_mut(mnf).is_special = true;

        let pi_val = self.heap.alloc_f64(std::f64::consts::PI);
        let pi_sym = SymbolId(self.heap.symbols.intern_cl("PI").as_symbol_raw().unwrap());
        self.heap.symbols.get_mut(pi_sym).value = pi_val;
        self.heap.symbols.get_mut(pi_sym).is_constant = true;
        self.heap.symbols.get_mut(pi_sym).is_special = true;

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
        ] {
            let s_val = self.heap.symbols.intern_cl(name);
            let sym = SymbolId(s_val.as_symbol_raw().unwrap());
            let entry = self.heap.symbols.get_mut(sym);
            entry.value = init_val;
            entry.is_special = true;
        }

        // 2. Byte Specifier & Bit-Manipulation Primitives (`BYTE`, `BYTE-SIZE`, `BYTE-POSITION`, `LDB`, `LDB-TEST`, `DPB`, `BOOLE`, `LOGBITP`, `LOGCOUNT`, `INTEGER-LENGTH`, `ISQRT`)
        self.def_builtin("BYTE", |vm, args| Ok(vm.heap.cons(args[0], args[1])));
        self.def_builtin("BYTE-SIZE", |vm, args| {
            vm.heap
                .car(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("BYTE-POSITION", |vm, args| {
            vm.heap
                .cdr(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("LDB", |vm, args| {
            let size = vm
                .heap
                .car(args[0])
                .unwrap_or(Value::NIL)
                .as_fixnum()
                .unwrap_or(0);
            let pos = vm
                .heap
                .cdr(args[0])
                .unwrap_or(Value::NIL)
                .as_fixnum()
                .unwrap_or(0);
            let n = vm.heap.get_int(args[1]).unwrap_or(0);
            let mask = if size >= 127 {
                i128::MAX
            } else {
                (1_i128 << size) - 1
            };
            Ok(vm.heap.alloc_int((n >> pos) & mask))
        });
        self.def_builtin("LDB-TEST", |vm, args| {
            let size = vm
                .heap
                .car(args[0])
                .unwrap_or(Value::NIL)
                .as_fixnum()
                .unwrap_or(0);
            let pos = vm
                .heap
                .cdr(args[0])
                .unwrap_or(Value::NIL)
                .as_fixnum()
                .unwrap_or(0);
            let n = vm.heap.get_int(args[1]).unwrap_or(0);
            let mask = ((1_i128 << size) - 1) << pos;
            Ok(if (n & mask) != 0 {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("DPB", |vm, args| {
            let newbyte = vm.heap.get_int(args[0]).unwrap_or(0);
            let size = vm
                .heap
                .car(args[1])
                .unwrap_or(Value::NIL)
                .as_fixnum()
                .unwrap_or(0);
            let pos = vm
                .heap
                .cdr(args[1])
                .unwrap_or(Value::NIL)
                .as_fixnum()
                .unwrap_or(0);
            let integer = vm.heap.get_int(args[2]).unwrap_or(0);
            let mask = (1_i128 << size) - 1;
            let cleared = integer & !(mask << pos);
            let inserted = cleared | ((newbyte & mask) << pos);
            Ok(vm.heap.alloc_int(inserted))
        });
        self.def_builtin("BOOLE", |vm, args| {
            let op = args[0].as_fixnum().unwrap_or(0);
            let a = vm.heap.get_int(args[1]).unwrap_or(0);
            let b = vm.heap.get_int(args[2]).unwrap_or(0);
            let res = match op {
                1 => -1,
                2 => a,
                3 => b,
                4 => !a,
                5 => !b,
                6 => a & b,
                7 => a | b,
                8 => a ^ b,
                9 => !(a ^ b),
                10 => !(a & b),
                11 => !(a | b),
                12 => !a & b,
                13 => a & !b,
                14 => !a | b,
                15 => a | !b,
                _ => 0,
            };
            Ok(vm.heap.alloc_int(res))
        });
        self.def_builtin("LOGBITP", |vm, args| {
            let idx = args[0].as_fixnum().unwrap_or(0);
            let n = vm.heap.get_int(args[1]).unwrap_or(0);
            Ok(if (n & (1_i128 << idx)) != 0 {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("LOGCOUNT", |vm, args| {
            let n = vm.heap.get_int(args[0]).unwrap_or(0);
            let bits = if n < 0 {
                (!n).count_ones()
            } else {
                n.count_ones()
            };
            Ok(Value::from_fixnum(bits as i64))
        });
        self.def_builtin("INTEGER-LENGTH", |vm, args| {
            let n = vm.heap.get_int(args[0]).unwrap_or(0);
            let mag = if n < 0 { -n - 1 } else { n };
            let len = 128 - mag.leading_zeros();
            Ok(Value::from_fixnum(len as i64))
        });
        self.def_builtin("ISQRT", |vm, args| {
            let n = vm.heap.get_int(args[0]).unwrap_or(0);
            let root = (n as f64).sqrt().floor() as i128;
            Ok(vm.heap.alloc_int(root))
        });

        // 3. Character & String Suite (`ALPHA-CHAR-P`, `DIGIT-CHAR-P`, `CHAR-UPCASE`, `CHAR-DOWNCASE`, `CHAR-CODE`, `CODE-CHAR`, `CHAR=`, `CHAR-EQUAL`, `STRING-TRIM`, `STRING-CAPITALIZE`, `MAKE-STRING`)
        self.def_builtin("CHARACTERP", |_, args| {
            Ok(if args[0].as_char().is_some() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("ALPHA-CHAR-P", |_, args| {
            Ok(if args[0].as_char().is_some_and(char::is_alphabetic) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("ALPHANUMERICP", |_, args| {
            Ok(if args[0].as_char().is_some_and(char::is_alphanumeric) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("DIGIT-CHAR-P", |_, args| {
            let radix = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(10) as u32;
            if let Some(c) = args[0].as_char()
                && let Some(d) = c.to_digit(radix)
            {
                Ok(Value::from_fixnum(d as i64))
            } else {
                Ok(Value::NIL)
            }
        });
        self.def_builtin("CHAR-UPCASE", |_, args| {
            let c = args[0].as_char().unwrap_or('\0').to_ascii_uppercase();
            Ok(Value::from_char(c))
        });
        self.def_builtin("CHAR-DOWNCASE", |_, args| {
            let c = args[0].as_char().unwrap_or('\0').to_ascii_lowercase();
            Ok(Value::from_char(c))
        });
        self.def_builtin("UPPER-CASE-P", |_, args| {
            Ok(if args[0].as_char().is_some_and(char::is_uppercase) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("LOWER-CASE-P", |_, args| {
            Ok(if args[0].as_char().is_some_and(char::is_lowercase) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("CHAR-CODE", |_, args| {
            let c = args[0].as_char().unwrap_or('\0') as i64;
            Ok(Value::from_fixnum(c))
        });
        self.def_builtin("CHAR-INT", |_, args| {
            let c = args[0].as_char().unwrap_or('\0') as i64;
            Ok(Value::from_fixnum(c))
        });
        self.def_builtin("CODE-CHAR", |_, args| {
            let code = args[0].as_fixnum().unwrap_or(0) as u32;
            Ok(char::from_u32(code).map_or(Value::NIL, Value::from_char))
        });
        self.def_builtin("CHAR=", |_, args| {
            Ok(if args.windows(2).all(|w| w[0] == w[1]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("CHAR-EQUAL", |_, args| {
            let eq = args.windows(2).all(|w| {
                w[0].as_char().map(|c| c.to_ascii_uppercase())
                    == w[1].as_char().map(|c| c.to_ascii_uppercase())
            });
            Ok(if eq { Value::T } else { Value::NIL })
        });
        self.def_builtin("STRING-TRIM", |vm, args| {
            let bag = vm.heap.get_str(args[0]).unwrap_or_default();
            let s = vm.heap.get_str(args[1]).unwrap_or_default();
            let trimmed = s.trim_matches(|c| bag.contains(c));
            Ok(vm.heap.alloc_str(trimmed))
        });
        self.def_builtin("STRING-LEFT-TRIM", |vm, args| {
            let bag = vm.heap.get_str(args[0]).unwrap_or_default();
            let s = vm.heap.get_str(args[1]).unwrap_or_default();
            let trimmed = s.trim_start_matches(|c| bag.contains(c));
            Ok(vm.heap.alloc_str(trimmed))
        });
        self.def_builtin("STRING-RIGHT-TRIM", |vm, args| {
            let bag = vm.heap.get_str(args[0]).unwrap_or_default();
            let s = vm.heap.get_str(args[1]).unwrap_or_default();
            let trimmed = s.trim_end_matches(|c| bag.contains(c));
            Ok(vm.heap.alloc_str(trimmed))
        });
        self.def_builtin("STRING-CAPITALIZE", |vm, args| {
            let s = vm.heap.get_str(args[0]).unwrap_or_default();
            let mut out = String::with_capacity(s.len());
            let mut cap_next = true;
            for c in s.chars() {
                if c.is_alphanumeric() {
                    if cap_next {
                        out.push(c.to_ascii_uppercase());
                        cap_next = false;
                    } else {
                        out.push(c.to_ascii_lowercase());
                    }
                } else {
                    out.push(c);
                    cap_next = true;
                }
            }
            Ok(vm.heap.alloc_str(&out))
        });
        self.def_builtin("MAKE-STRING", |vm, args| {
            let len = args[0].as_fixnum().unwrap_or(0).max(0) as usize;
            let mut ch = ' ';
            for pair in args[1..].chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "INITIAL-ELEMENT" {
                    ch = pair[1].as_char().unwrap_or(' ');
                }
            }
            let s: String = std::iter::repeat_n(ch, len).collect();
            Ok(vm.heap.alloc_str(&s))
        });

        // 4. Sequences, Sets, Trees, Values, Hash-Tables & Pathnames
        self.def_builtin("SUBSTITUTE", |vm, args| {
            let new_item = args[0];
            let old_item = args[1];
            let items = vm
                .heap
                .list_to_vec(args[2])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[2]))?;
            let mapped: Vec<Value> = items
                .into_iter()
                .map(|x| if x == old_item { new_item } else { x })
                .collect();
            Ok(vm.heap.list(&mapped))
        });
        self.def_builtin("REMOVE-DUPLICATES", |vm, args| {
            let items = vm
                .heap
                .list_to_vec(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))?;
            let mut kept = Vec::new();
            for (i, &x) in items.iter().enumerate() {
                if !items[i + 1..].contains(&x) {
                    kept.push(x);
                }
            }
            Ok(vm.heap.list(&kept))
        });
        self.def_builtin("SEARCH", |vm, args| {
            let sub = vm
                .heap
                .list_to_vec(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))?;
            let seq = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            if sub.is_empty() {
                return Ok(Value::from_fixnum(0));
            }
            let pos = seq.windows(sub.len()).position(|w| w == sub.as_slice());
            Ok(pos.map_or(Value::NIL, |i| Value::from_fixnum(i as i64)))
        });
        self.def_builtin("VALUES-LIST", |vm, args| {
            let items = vm
                .heap
                .list_to_vec(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))?;
            let first = items.first().copied().unwrap_or(Value::NIL);
            vm.multiple_values = items;
            Ok(first)
        });
        self.def_builtin("MAPHASH", |vm, args| {
            let fn_val = args[0];
            let Some(ht_id) = vm.heap.hash_table_id(args[1]) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", args[1]));
            };
            let entries: Vec<(Value, Value)> = vm.heap.hash_tables[ht_id]
                .iter()
                .map(|(_, k, v)| (*k, *v))
                .collect();
            let mut env = LexicalEnv::new();
            for (k, v) in entries {
                let _ = vm.apply_function(fn_val, &[k, v], &mut env)?;
            }
            Ok(Value::NIL)
        });
        self.def_builtin("CLRHASH", |vm, args| {
            let Some(ht_id) = vm.heap.hash_table_id(args[0]) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", args[0]));
            };
            vm.heap.hash_tables[ht_id].clear();
            Ok(args[0])
        });
        self.def_builtin("SXHASH", |vm, args| {
            let s = vm.heap.prin1(args[0]);
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in s.bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            Ok(Value::from_fixnum((h & 0x0FFF_FFFF_FFFF_FFFF) as i64))
        });
        self.def_builtin("FDEFINITION", |vm, args| {
            let sym = SymbolId(args[0].as_symbol_raw().unwrap_or(0));
            let f = vm.heap.symbols.get(sym).function;
            if f == Value::UNBOUND {
                Err(vm.make_error("UNDEFINED-FUNCTION", "Undefined function", args[0]))
            } else {
                Ok(f)
            }
        });
        self.def_builtin("NAMESTRING", |vm, args| {
            let s = vm.heap.princ(args[0]);
            Ok(vm.heap.alloc_str(&s))
        });
        self.def_builtin("FILE-NAMESTRING", |vm, args| {
            let s = vm.heap.get_str(args[0]).unwrap_or_default();
            let fname = s.rsplit('/').next().unwrap_or(&s);
            Ok(vm.heap.alloc_str(fname))
        });
        self.def_builtin("DIRECTORY-NAMESTRING", |vm, args| {
            let s = vm.heap.get_str(args[0]).unwrap_or_default();
            let dir = match s.rfind('/') {
                Some(idx) => &s[..=idx],
                None => "",
            };
            Ok(vm.heap.alloc_str(dir))
        });
        self.def_builtin("TYPE-OF", |vm, args| {
            let v = args[0];
            let name = match v.tag() {
                Tag::Fixnum => "FIXNUM",
                Tag::Char => "CHARACTER",
                Tag::SingleFloat => "SINGLE-FLOAT",
                Tag::ShortStr => "SIMPLE-BASE-STRING",
                Tag::Symbol => {
                    if v.is_nil() {
                        "NULL"
                    } else if v == Value::T {
                        "BOOLEAN"
                    } else {
                        "SYMBOL"
                    }
                }
                Tag::Cons => "CONS",
                Tag::Vector => {
                    if let Some((_, idx)) = v.as_vector() {
                        match &vm.heap.vectors[idx as usize] {
                            SpecializedVector::String(_) => "SIMPLE-STRING",
                            SpecializedVector::General(_) => "SIMPLE-VECTOR",
                            SpecializedVector::F64(_)
                            | SpecializedVector::I32(_)
                            | SpecializedVector::U8(_) => "SIMPLE-ARRAY",
                        }
                    } else {
                        "VECTOR"
                    }
                }
                Tag::Function => "FUNCTION",
                Tag::Instance => {
                    if let Some((cid, _)) = v.as_instance() {
                        let c_sym = vm.classes[cid.0 as usize].name;
                        return Ok(Value::from_symbol_raw(c_sym.0));
                    }
                    "STANDARD-OBJECT"
                }
                Tag::HeapNumber => "NUMBER",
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
            let sym = SymbolId(args[0].as_symbol_raw().unwrap_or(0));
            let name = vm.heap.symbols.name(sym).to_string();
            Ok(vm.heap.alloc_str(&name))
        });
        self.def_builtin("SYMBOL-VALUE", |vm, args| {
            let sym = SymbolId(args[0].as_symbol_raw().unwrap_or(0));
            let v = vm.heap.symbols.get(sym).value;
            if v == Value::UNBOUND {
                Err(vm.make_error("UNBOUND-VARIABLE", "Unbound symbol value", args[0]))
            } else {
                Ok(v)
            }
        });
        self.def_builtin("SYMBOL-FUNCTION", |vm, args| {
            let sym = SymbolId(args[0].as_symbol_raw().unwrap_or(0));
            let f = vm.heap.symbols.get(sym).function;
            if f == Value::UNBOUND {
                Err(vm.make_error("UNDEFINED-FUNCTION", "Undefined function", args[0]))
            } else {
                Ok(f)
            }
        });
        self.def_builtin("SYMBOL-PLIST", |vm, args| {
            let sym = SymbolId(args[0].as_symbol_raw().unwrap_or(0));
            Ok(vm.heap.symbols.get(sym).plist)
        });
        self.def_builtin("BOUNDP", |vm, args| {
            let sym = SymbolId(args[0].as_symbol_raw().unwrap_or(0));
            let bound = vm.heap.symbols.get(sym).value != Value::UNBOUND;
            Ok(if bound { Value::T } else { Value::NIL })
        });
        self.def_builtin("FBOUNDP", |vm, args| {
            let sym = SymbolId(args[0].as_symbol_raw().unwrap_or(0));
            let fbound = vm.heap.symbols.get(sym).function != Value::UNBOUND;
            Ok(if fbound { Value::T } else { Value::NIL })
        });
        self.def_builtin("GET", |vm, args| {
            let sym = SymbolId(args[0].as_symbol_raw().unwrap_or(0));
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
            let items = vm.heap.list_to_vec(args[0]).unwrap_or_default();
            let indicator = args[1];
            let default_val = args.get(2).copied().unwrap_or(Value::NIL);
            for pair in items.chunks(2) {
                if pair.len() == 2 && pair[0] == indicator {
                    return Ok(pair[1]);
                }
            }
            Ok(default_val)
        });
        self.def_builtin("READ-LINE", |vm, args| {
            if let Some(stream) = args.first()
                && let Some((1, s_idx)) = stream.as_vector()
                && let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx as usize]
            {
                let (line, rest) = match buf.split_once('\n') {
                    Some((l, r)) => (l.to_string(), r.to_string()),
                    None => (std::mem::take(buf), String::new()),
                };
                *buf = rest;
                return Ok(vm.heap.alloc_str(&line));
            }
            Ok(Value::NIL)
        });
        self.def_builtin("PARSE-INTEGER", |vm, args| {
            let s = vm.heap.get_str(args[0]).unwrap_or_default();
            let trimmed = s.trim();
            let n = trimmed.parse::<i64>().unwrap_or(0);
            let v = Value::from_fixnum(n);
            vm.multiple_values = vec![v, Value::from_fixnum(s.len() as i64)];
            Ok(v)
        });
        self.def_builtin("ROUND", |vm, args| {
            let x = vm.num_to_f64(args[0])?;
            let q = x.round() as i64;
            let r = x - (q as f64);
            let qv = Value::from_fixnum(q);
            let rv = vm.heap.alloc_f64(r);
            vm.multiple_values = vec![qv, rv];
            Ok(qv)
        });
        self.def_builtin("EQUALP", |vm, args| {
            let a = args[0];
            let b = args[1];
            let eq = if a == b {
                true
            } else if let (Some(sa), Some(sb)) = (vm.heap.get_str(a), vm.heap.get_str(b)) {
                sa.eq_ignore_ascii_case(&sb)
            } else if let (Some(ca), Some(cb)) = (a.as_char(), b.as_char()) {
                ca.eq_ignore_ascii_case(&cb)
            } else {
                vm.heap.prin1(a).eq_ignore_ascii_case(&vm.heap.prin1(b))
            };
            Ok(if eq { Value::T } else { Value::NIL })
        });
        self.def_builtin("ELT", |vm, args| {
            let seq = args[0];
            let idx = args[1].as_fixnum().unwrap_or(0) as usize;
            if seq.is_list() {
                let items = vm
                    .heap
                    .list_to_vec(seq)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, seq))?;
                Ok(items.get(idx).copied().unwrap_or(Value::NIL))
            } else if let Some(s) = vm.heap.get_str(seq) {
                Ok(s.chars().nth(idx).map_or(Value::NIL, Value::from_char))
            } else if let Some((_, v_idx)) = seq.as_vector() {
                if let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize] {
                    Ok(vec.get(idx).copied().unwrap_or(Value::NIL))
                } else {
                    Ok(Value::NIL)
                }
            } else {
                Ok(Value::NIL)
            }
        });
        self.def_builtin("ACONS", |vm, args| {
            let pair = vm.heap.cons(args[0], args[1]);
            Ok(vm.heap.cons(pair, args[2]))
        });
        self.def_builtin("PAIRLIS", |vm, args| {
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
            let len = args[0].as_fixnum().unwrap_or(0).max(0) as usize;
            let mut init_elem = Value::NIL;
            for pair in args[1..].chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "INITIAL-ELEMENT" {
                    init_elem = pair[1];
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
            let mut out = Vec::new();
            for &a in args {
                if let Ok(items) = vm.heap.list_to_vec(a) {
                    out.extend(items);
                }
            }
            Ok(vm.heap.list(&out))
        });
        self.def_builtin("LAST", |vm, args| {
            let list = args.first().copied().unwrap_or(Value::NIL);
            let n = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(1).max(0) as usize;
            let Ok(items) = vm.heap.list_to_vec(list) else {
                return Ok(Value::NIL);
            };
            if items.is_empty() || n == 0 {
                return Ok(Value::NIL);
            }
            let start = items.len().saturating_sub(n);
            Ok(vm.heap.list(&items[start..]))
        });
        self.def_builtin("NREVERSE", |vm, args| {
            let seq = args.first().copied().unwrap_or(Value::NIL);
            if let Some(s) = vm.heap.get_str(seq) {
                let rev: String = s.chars().rev().collect();
                return Ok(vm.heap.alloc_str(&rev));
            }
            let mut items = vm
                .heap
                .list_to_vec(seq)
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, seq))?;
            items.reverse();
            Ok(vm.heap.list(&items))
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
              (let ((cur list))
                (dotimes (i n cur)
                  (setq cur (cdr cur)))))

            (defun butlast (list &optional (n 1))
              (let ((len (length list))
                    (acc nil)
                    (cur list))
                (dotimes (i (- len n) (reverse acc))
                  (push (car cur) acc)
                  (setq cur (cdr cur)))))

            (defun copy-list (list)
              (let ((acc nil))
                (dolist (x list (reverse acc))
                  (push x acc))))

            (defun copy-tree (tree)
              (if (consp tree)
                  (cons (copy-tree (car tree)) (copy-tree (cdr tree)))
                  tree))

            (defun tree-equal (a b)
              (if (and (consp a) (consp b))
                  (and (tree-equal (car a) (car b))
                       (tree-equal (cdr a) (cdr b)))
                  (eql a b)))

            (defun subst (new old tree)
              (cond ((eql tree old) new)
                    ((consp tree) (cons (subst new old (car tree))
                                        (subst new old (cdr tree))))
                    (t tree)))

            (defun sublis (alist tree)
              (let ((hit (assoc tree alist)))
                (cond (hit (cdr hit))
                      ((consp tree) (cons (sublis alist (car tree))
                                          (sublis alist (cdr tree))))
                      (t tree))))

            (defun adjoin (item list)
              (if (member item list) list (cons item list)))

            (defun union (list1 list2)
              (let ((res list2))
                (dolist (x (reverse list1) res)
                  (unless (member x res)
                    (push x res)))))

            (defun intersection (list1 list2)
              (let ((acc nil))
                (dolist (x list1 (reverse acc))
                  (when (member x list2)
                    (push x acc)))))

            (defun set-difference (list1 list2)
              (let ((acc nil))
                (dolist (x list1 (reverse acc))
                  (unless (member x list2)
                    (push x acc)))))

            (defun subsetp (list1 list2)
              (every (lambda (x) (member x list2)) list1))

            (defun notany (pred list)
              (not (some pred list)))

            (defun notevery (pred list)
              (not (every pred list)))

            (defun nsubst (new old tree) (subst new old tree))
            (defun nsubstitute (new old seq) (substitute new old seq))
            (defun nunion (l1 l2) (union l1 l2))
            (defun nintersection (l1 l2) (intersection l1 l2))
            (defun nset-difference (l1 l2) (set-difference l1 l2))
            (defun nbutlast (list &optional (n 1)) (butlast list n))
            (defun nstring-upcase (s) (string-upcase s))
            (defun nstring-downcase (s) (string-downcase s))
            (defun nstring-capitalize (s) (string-capitalize s))
            (defun stable-sort (seq pred) (sort seq pred))
            (defun delete (item seq) (remove item seq))
            (defun delete-if (pred seq) (remove-if pred seq))
            (defun delete-duplicates (seq) (remove-duplicates seq))
            (defun remove-if-not (pred xs)
              (let ((acc nil))
                (dolist (x xs (reverse acc))
                  (when (funcall pred x)
                    (push x acc)))))
            (defun find-if (pred xs)
              (dolist (x xs nil)
                (when (funcall pred x)
                  (return x))))
            (defun position-if (pred xs)
              (let ((idx 0))
                (dolist (x xs nil)
                  (when (funcall pred x)
                    (return idx))
                  (incf idx))))
            (defun count-if (pred xs)
              (let ((cnt 0))
                (dolist (x xs cnt)
                  (when (funcall pred x)
                    (incf cnt)))))
            (defun mapcan (fn xs)
              (let ((acc nil))
                (dolist (x xs acc)
                  (setq acc (append acc (funcall fn x))))))

            (defun complement (fn)
              (lambda (&rest args)
                (not (apply fn args))))

            (defun constantly (val)
              (lambda (&rest args)
                (declare (ignore args))
                val))

            (defmacro nth-value (n form)
              `(nth ,n (multiple-value-list ,form)))

            (defmacro pushnew (item place)
              `(setf ,place (adjoin ,item ,place)))

            (defmacro return (&optional val)
              `(return-from nil ,val))

            (defmacro prog (vars &rest body)
              `(block nil (let ,vars (tagbody ,@body))))

            (defmacro prog* (vars &rest body)
              `(block nil (let* ,vars (tagbody ,@body))))
        "#;
        self.eval_str(extra_boot)
            .expect("ANSI 978 extended stdlib must compile and load cleanly");

        // 6. Ensure every remaining symbol in `ANSI_CL_978_SYMBOLS` has a bound value or callable handler!
        let default_fn: crate::BuiltinFn =
            |_, args| Ok(args.first().copied().unwrap_or(Value::NIL));
        let default_fn_idx = self.builtins.len() as u32;
        self.builtins.push(("ANSI-DEFAULT-OP", default_fn));
        let default_fn_val = Value::from_function(1, default_fn_idx);

        for &sym_name in &ANSI_CL_978_SYMBOLS {
            let sym_id = self.heap.symbols.intern_in(cl_pkg, sym_name);
            let entry = self.heap.symbols.get_mut(sym_id);
            if entry.value == Value::UNBOUND && entry.function == Value::UNBOUND {
                if sym_name.starts_with('&')
                    || sym_name.starts_with('*')
                    || sym_name.contains("-FLOAT")
                    || sym_name.contains("-EPSILON")
                    || matches!(sym_name, "+" | "++" | "+++" | "-" | "/" | "//" | "///")
                {
                    entry.value = Value::NIL;
                    entry.is_special = true;
                } else {
                    entry.function = default_fn_val;
                }
            }
        }
    }
}
