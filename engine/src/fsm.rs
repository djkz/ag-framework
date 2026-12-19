//! A tuple is a parallel state. Only regions handling the event participate.
//! Each sees just its own phase. The tuple is replaced atomically or refused.
pub use c1_derive::Finite;

pub trait Finite: Copy + Eq + 'static {
    const ALL: &'static [Self];
    fn name(self) -> &'static str;
}
pub enum Step<S> {
    Ignore,
    Refuse,
    To(S),
}
pub trait Region<E: Finite>: Finite {
    fn react(self, event: E) -> Step<Self>;
}
pub trait Parallel<E: Finite>: Copy {
    fn step(self, event: E) -> Option<Self>;
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    fn describe(self, proof: &mut Proof<E>);
}

fn advance<S: Region<E>, E: Finite>(s: S, e: E, handled: &mut bool) -> Option<S> {
    match s.react(e) {
        Step::Ignore => Some(s),
        Step::Refuse => None,
        Step::To(next) => {
            *handled = true;
            Some(next)
        }
    }
}

macro_rules! parallel {
    ($($region:ident:$index:tt),+) => {
        impl<E:Finite,$($region:Region<E>),+> Parallel<E> for ($($region,)+) {
            fn step(self,event:E)->Option<Self>{
                let mut handled=false;
                let next=($(advance(self.$index,event,&mut handled)?,)+);
                handled.then_some(next)
            }
            #[cfg(not(target_arch="wasm32"))]
            fn describe(self,proof:&mut Proof<E>){
                $(proof.region(self.$index);)+
            }
        }
    }
}
parallel!(A:0);
parallel!(A:0,B:1);
parallel!(A:0,B:1,C:2);
parallel!(A:0,B:1,C:2,D:3);

#[cfg(not(target_arch = "wasm32"))]
mod verify;
#[cfg(not(target_arch = "wasm32"))]
pub use verify::{Proof, Report};
