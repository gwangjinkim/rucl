use rucl_vm::Vm;

#[test]
fn minor_gc_preserves_live_nursery_conses_across_all_containers() {
    let mut vm = Vm::new();
    vm.eval_str(
        r#"
        (defparameter *g-list* (list 1 2 3))
        (defparameter *g-cyc* '#1=(99 . #1#))
        (defparameter *g-vec* (vector (list 'a 'b) (list 'c 'd)))
        (defparameter *g-ht-eq* (make-hash-table :test 'eq))
        (defparameter *g-key* (list :key 1))
        (setf (gethash *g-key* *g-ht-eq*) (list :val 42))
        (defparameter *g-ht-eql* (make-hash-table :test 'eql))
        (defparameter *g-key2* (list :eql-key 2))
        (setf (gethash *g-key2* *g-ht-eql*) (list :val 84))
        (defclass gc-box () ((data :initarg :data :accessor gc-box-data)))
        (defparameter *g-inst* (make-instance 'gc-box :data (list 'inside 'instance)))
        (defparameter *g-fn* (let ((captured (list 7 8 9))) (lambda () captured)))
        ;; Allocate extra nursery garbage before collecting
        (dotimes (i 5000) (list i (+ i 1)))
        (sb-ext:gc)
        "#,
    )
    .unwrap();

    let check = vm
        .eval_str(
            r#"(list *g-list*
                     (car *g-cyc*)
                     (cadr *g-cyc*)
                     (eq *g-cyc* (cdr *g-cyc*))
                     (aref *g-vec* 0)
                     (gethash *g-key* *g-ht-eq*)
                     (gethash *g-key2* *g-ht-eql*)
                     (gc-box-data *g-inst*)
                     (funcall *g-fn*)) "#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(check),
        "((1 2 3) 99 99 T (A B) (:VAL 42) (:VAL 84) (INSIDE INSTANCE) (7 8 9))"
    );
}

#[test]
fn major_gc_reclaims_dead_old_objects_across_all_arenas() {
    let mut vm = Vm::new();
    vm.eval_str(
        r#"
        (defclass dead-node () ((x :initarg :x)))
        (defparameter *live-anchor* (list (vector 1 2) "keep-long-string"))
        (defun alloc-garbage (i)
          (let ((dead-list (list 1 2 3 4 5))
                (dead-vec (make-array 50 :initial-element 0))
                (dead-str (make-string 32 :initial-element #\x))
                (dead-flt (+ 1.25d0 i))
                (dead-big (expt 2 (+ 100 (mod i 5))))
                (dead-rat (/ (+ 7 i) (+ 13 i)))
                (dead-cpx (complex (+ 1.5d0 i) 2.5d0))
                (dead-ht (make-hash-table))
                (dead-inst (make-instance 'dead-node :x i)))
            (setf (gethash 'k dead-ht) dead-list)
            (list dead-vec dead-str dead-flt dead-big dead-rat dead-cpx dead-ht dead-inst)))
        (dotimes (i 1500)
          (alloc-garbage i))
        ;; Promote everything first so garbage sits in old generation
        (sb-ext:gc)
        "#,
    )
    .unwrap();

    let before = vm.heap.live_counts();
    assert!(before.cons_old > 10_000);
    assert!(before.vectors > 1000);
    assert!(before.floats > 400);
    assert!(before.bignums > 400);
    assert!(before.ratios > 400);
    assert!(before.complexes > 400);
    assert!(before.instances > 400);
    assert!(before.hash_tables > 400);

    let reclaimed = vm.eval_str("(sb-ext:gc :full t)").unwrap();
    assert!(reclaimed.as_fixnum().unwrap_or(0) > 4000);

    let after = vm.heap.live_counts();
    assert!(after.major_gc_count >= 1);
    assert!(after.cons_old < before.cons_old / 2);
    assert!(after.vectors < before.vectors / 2);
    assert!(after.floats < before.floats / 2);
    assert!(after.bignums < before.bignums / 2);
    assert!(after.ratios < before.ratios / 2);
    assert!(after.complexes < before.complexes / 2);
    assert!(after.instances < before.instances / 2);
    assert!(after.hash_tables < before.hash_tables / 2);

    // Live anchor survived intact
    let anchor = vm.eval_str("*live-anchor*").unwrap();
    assert_eq!(vm.heap.prin1(anchor), "(#(1 2) \"keep-long-string\")");
}

#[test]
fn major_gc_stress_keeps_live_counts_flat_and_preserves_stack_locals() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"
            (defun stress-cycle (rounds)
              (let ((survivor (list :ok 123)))
                (dotimes (r rounds)
                  (dotimes (i 400)
                    (list i (vector i (+ i 1)) "temp-heap-string" (+ 0.5d0 i)))
                  (sb-ext:gc :full t))
                survivor))
            (compile 'stress-cycle)
            (stress-cycle 30)
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(:OK 123)");

    let counts = vm.heap.live_counts();
    // Free-lists reuse slots instead of growing unboundedly over 30 rounds!
    assert!(
        vm.heap.vectors.len() < 2000,
        "Expected free-list slot reuse to bound vector arena len, got {}",
        vm.heap.vectors.len()
    );
    assert!(counts.major_gc_count >= 30);
}

#[test]
fn weak_pointers_retain_live_objects_and_clear_unreachable_objects() {
    let mut vm = Vm::new();
    let res_before = vm
        .eval_str(
            r#"
            (defparameter *strong-ref* (list 'keep 'me))
            (defparameter *wp-live* (sb-ext:make-weak-pointer *strong-ref*))
            (defparameter *wp-dead* (sb-ext:make-weak-pointer (list 'ephemeral 'data)))
            (sb-ext:gc :full t)
            (list (sb-ext:weak-pointer-p *wp-live*)
                  (sb-ext:weak-pointer-p 42)
                  (multiple-value-list (sb-ext:weak-pointer-value *wp-live*))
                  (multiple-value-list (sb-ext:weak-pointer-value *wp-dead*)))
            "#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res_before),
        "(T NIL ((KEEP ME) T) (NIL NIL))"
    );
    let res_after = vm
        .eval_str(
            r#"
            (setf *strong-ref* nil)
            (sb-ext:gc :full t)
            (multiple-value-list (sb-ext:weak-pointer-value *wp-live*))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res_after), "(NIL NIL)");
}

#[test]
fn finalizers_run_once_on_collection_and_cancel_suppresses() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"
            (defparameter *fin-count* 0)
            (defparameter *cancel-count* 0)
            (defun bump-fin () (incf *fin-count*))
            (defun bump-cancel () (incf *cancel-count*))
            (let ((live-obj (list 'stay))
                  (dead-obj (list 'go))
                  (cancelled-obj (list 'cancel)))
              (sb-ext:finalize live-obj #'bump-fin)
              (sb-ext:finalize dead-obj #'bump-fin)
              (sb-ext:finalize cancelled-obj #'bump-cancel)
              (sb-ext:cancel-finalization cancelled-obj)
              (setf dead-obj nil)
              (setf cancelled-obj nil)
              ;; While inside let, live-obj is still rooted on stack/env!
              (sb-ext:gc :full t)
              (list *fin-count* *cancel-count* (car live-obj)))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(1 0 STAY)");

    // Now live-obj is out of scope; another full GC should finalize it once.
    let res2 = vm
        .eval_str(
            r#"
            (sb-ext:gc :full t)
            (sb-ext:gc :full t)
            (list *fin-count* *cancel-count*)
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res2), "(2 0)");
}

#[test]
fn room_prints_memory_report_and_returns_zero_values() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"
            (let ((vals nil)
                  (out (with-output-to-string (*standard-output*)
                         (setf vals (multiple-value-list (room))))))
              (list vals
                    (not (null (search "Cons cells" out)))
                    (not (null (search "Collections" out)))))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(NIL T T)");
}

#[test]
fn major_gc_prunes_closed_streams_and_string_stream_side_tables() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"
            (defclass dummy-stream (sb-gray:fundamental-output-stream) ())
            ;; Allocate and close several dummy-stream instances and string streams,
            ;; drop all references, collect full GC, then reallocate reusing indices.
            (dotimes (_ 16)
              (let ((inst (make-instance 'dummy-stream))
                    (ss (make-string-output-stream)))
                (close inst)
                (close ss)))
            (sb-ext:gc :full t)
            (let ((all-open t)
                  (any-string-is-stream nil))
              (dotimes (_ 16)
                (let ((inst (make-instance 'dummy-stream))
                      (str (copy-seq "plain-string")))
                  (unless (open-stream-p inst)
                    (setf all-open nil))
                  (when (streamp str)
                    (setf any-string-is-stream t))))
              (list all-open any-string-is-stream))
            "#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(T NIL)");
}
