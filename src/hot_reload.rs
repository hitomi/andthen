use gpui::App;

// Resolve a concrete function on each invocation, before the callback is
// erased into dyn Fn. The closure's captured state stays with its owner.
pub fn callback<F: Fn(&mut App) + 'static>(run: F) -> impl Fn(&mut App) {
    #[inline(never)]
    fn invoke<F: Fn(&mut App)>(run: &F, cx: &mut App) {
        run(cx);
    }

    move |cx| subsecond::HotFn::current(invoke::<F>).call((&run, cx))
}
