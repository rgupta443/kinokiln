"""Engine implementations. Each module is imported only inside the worker that needs it,
so heavy dependencies (MLX, model code) are never loaded by unrelated workers."""
