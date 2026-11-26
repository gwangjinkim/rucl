use super::Vm;

impl Vm {
    /// Bootstrap standard ANSI Common Lisp macros & list utilities in Common Lisp itself!
    /// Provenance: Clean-room ANSI X3.226-1994 / Public Domain CMUCL idioms.
    pub(crate) fn load_bootstrap_stdlib(&mut self) {
        let boot_src = r#"
            (defmacro when (test &rest body)
              `(if ,test (progn ,@body) nil))

            (defmacro unless (test &rest body)
              `(if ,test nil (progn ,@body)))

            (defmacro cond (&rest clauses)
              (if (null clauses)
                  nil
                  (let ((clause (car clauses))
                        (rest-clauses (cdr clauses)))
                    (if (null (cdr clause))
                        (let ((tmp (gensym "COND")))
                          `(let ((,tmp ,(car clause)))
                             (if ,tmp ,tmp (cond ,@rest-clauses))))
                        (if (eq (car clause) t)
                            `(progn ,@(cdr clause))
                            `(if ,(car clause)
                                 (progn ,@(cdr clause))
                                 (cond ,@rest-clauses)))))))

            (defmacro and (&rest forms)
              (if (null forms)
                  t
                  (if (null (cdr forms))
                      (car forms)
                      `(if ,(car forms) (and ,@(cdr forms)) nil))))

            (defmacro or (&rest forms)
              (if (null forms)
                  nil
                  (if (null (cdr forms))
                      (car forms)
                      (let ((tmp (gensym "OR")))
                        `(let ((,tmp ,(car forms)))
                           (if ,tmp ,tmp (or ,@(cdr forms))))))))

            (defmacro prog1 (first-form &rest body)
              (let ((val (gensym "PROG1")))
                `(let ((,val ,first-form))
                   ,@body
                   ,val)))

            (defmacro with-compilation-unit (options &rest body)
              `(unwind-protect
                   (progn
                     (rucl::%begin-compilation-unit)
                     ,@body)
                 (rucl::%end-compilation-unit)))
            (defmacro dolist (spec &rest body)
              (let ((var (car spec))
                    (list-form (car (cdr spec)))
                    (result-form (car (cdr (cdr spec))))
                    (cur (gensym "DOLIST-CUR"))
                    (loop-start (gensym "DOLIST-START"))
                    (loop-end (gensym "DOLIST-END")))
                `(block nil
                   (let ((,cur ,list-form)
                         (,var nil))
                     (tagbody
                       ,loop-start
                       (if (null ,cur)
                           (go ,loop-end))
                       (setq ,var (car ,cur))
                       (setq ,cur (cdr ,cur))
                       ,@body
                       (go ,loop-start)
                       ,loop-end)
                     (setq ,var nil)
                     ,result-form))))

            (defmacro dotimes (spec &rest body)
              (let ((var (car spec))
                    (count-form (car (cdr spec)))
                    (result-form (car (cdr (cdr spec))))
                    (limit (gensym "DOTIMES-LIMIT"))
                    (loop-start (gensym "DOTIMES-START"))
                    (loop-end (gensym "DOTIMES-END")))
                `(block nil
                   (let ((,limit ,count-form)
                         (,var 0))
                     (tagbody
                       ,loop-start
                       (if (>= ,var ,limit)
                           (go ,loop-end))
                       ,@body
                       (setq ,var (1+ ,var))
                       (go ,loop-start)
                       ,loop-end)
                     ,result-form))))
        "#;
        self.eval_str(boot_src)
            .expect("Bootstrap stdlib must compile and load cleanly");
    }
}
