//! More of the program of `question_marks`: cleanups that fail, large errors, and a function that is
//! inline several times.

/// Comes behind the rest of the program.
pub(super) const CLEANUPS: &str = r"
// ---- A cleanup that fails the same way ----

// Nothing but the two calls tells the errors of `insert` and `rollback` apart. The types of the
// values change, so that an optimized build keeps each `?`.

#[inline(never)]
fn insert(n: u32) -> Result<u64, Low>
{
    let value = fail(n)?; // BREAK: insert
    Ok(u64::from(value) + 1)
}

#[inline(never)]
fn rollback(n: u32) -> Result<u64, Low>
{
    let value = fail(n)?; // BREAK: rollback
    Ok(u64::from(value) + 2)
}

/// Rolls back when it is dropped.
struct Transaction(u32);

impl Drop for Transaction
{
    #[inline(never)]
    fn drop(&mut self)
    {
        let _ = black_box(rollback(self.0));
    }
}

#[inline(never)]
fn guarded(n: u32) -> Result<(u64, u64), Low>
{
    let _transaction = Transaction(n);
    let value = insert(n)?; // BREAK: guarded
    Ok((value, value))
}

#[inline(never)]
fn after_guard(n: u32) -> Result<[u64; 3], Low>
{
    let value = guarded(n)?; // BREAK: after_guard
    Ok([value.0; 3])
}

#[inline(never)]
fn inspected(n: u32) -> Result<(u64, u64), Low>
{
    let value = insert(n).inspect_err(|_| drop(black_box(rollback(n))))?; // BREAK: inspected
    Ok((value, value))
}

#[inline(never)]
fn cleaned(n: u32) -> Result<(u64, u64), Low>
{
    let value = insert(n) // BREAK: cleaned
        .map_err(|low| {
            let _ = black_box(rollback(n));
            low
        })?;
    Ok((value, value))
}

#[inline(never)]
fn undo_and_return(n: u32) -> Result<u64, Low>
{
    if let Err(low) = insert(n) {
        let _ = black_box(rollback(n));
        return Err(low);
    }
    Ok(0)
}

#[inline(never)]
fn undone(n: u32) -> Result<(u64, u64), Low>
{
    let value = undo_and_return(n)?; // BREAK: undone
    Ok((value, value))
}

async fn insert_later(n: u32) -> Result<u64, Low>
{
    let value = fail(n)?; // BREAK: insert_later
    Ok(u64::from(value) + 1)
}

async fn rollback_later(n: u32) -> Result<u64, Low>
{
    let value = fail(n)?; // BREAK: rollback_later
    Ok(u64::from(value) + 2)
}

async fn undo_and_return_later(n: u32) -> Result<u64, Low>
{
    if let Err(low) = insert_later(n).await {
        let _ = rollback_later(n).await;
        return Err(low);
    }
    Ok(0)
}

async fn undone_later(n: u32) -> Result<(u64, u64), Low>
{
    let value = undo_and_return_later(n).await?; // BREAK: undone_later
    Ok((value, value))
}

#[inline(never)]
fn check(n: u32) -> Result<u64, Low>
{
    if black_box(n) > 0 { Err(Low(n + 100)) } else { Ok(0) }
}

/// The error that fails it was not made by `?`, and the cleanup fails with another.
#[inline(never)]
fn checked(n: u32) -> Result<(u64, u64), Low>
{
    let value = match check(n) { Ok(value) => Ok(value), Err(low) => { let _ = black_box(rollback(n)); Err(low) } }?; // BREAK: checked
    Ok((value, value))
}

/// As `checked`, and nothing is asked between the cleanup and the `?`.
#[inline(never)]
fn unasked(n: u32) -> Result<(u64, u64), Low>
{
    let value: u64 = { let _ = rollback(n); Err(Low(n)) }?; // BREAK: unasked
    Ok((value, value))
}

/// The value it returns has the error of `insert` in it, but has no error itself.
#[inline(never)]
fn wrapped(n: u32) -> Result<Result<u64, Low>, Low>
{
    Ok(insert(n))
}

#[inline(never)]
fn unwrapped(n: u32) -> Result<(u64, u64), Low>
{
    let value = wrapped(n).and_then(|_| check(n))?; // BREAK: unwrapped
    Ok((value, value))
}

/// The second `map` puts another error in the place of each, which reads the same.
#[inline(never)]
fn mapped_twice(n: u32) -> Result<usize, Low>
{
    let all: Vec<u64> = [n, n].iter().map(|n| insert(*n)).map(|found| found.or(Err(Low(n)))).collect::<Result<_, _>>()?; // BREAK: mapped_twice
    Ok(all.len())
}

#[inline(never)]
fn mapped_once(n: u32) -> Result<usize, Low>
{
    let all: Vec<u64> = [n, n].iter().map(|n| insert(*n)).collect::<Result<_, _>>()?; // BREAK: mapped_once
    Ok(all.len())
}

/// Puts another error in the place of one when it is dropped.
struct Replace<'a>(&'a mut Result<u64, Low>);

impl Drop for Replace<'_>
{
    #[inline(never)]
    fn drop(&mut self)
    {
        *self.0 = Err(Low(11));
    }
}

#[inline(never)]
fn replaced_by_guard(n: u32) -> Result<u64, Low>
{
    let mut result = insert(n);
    {
        let _replace = Replace(&mut result);
    }
    result
}

#[inline(never)]
fn after_replacing(n: u32) -> Result<(u64, u64), Low>
{
    let value = replaced_by_guard(n)?; // BREAK: after_replacing
    Ok((value, value))
}

struct Holder<'a>(&'a mut Result<u64, Low>);

/// As `Replace`, over one more address.
struct ReplaceHeld<'a, 'b>(&'a mut Holder<'b>);

impl Drop for ReplaceHeld<'_, '_>
{
    #[inline(never)]
    fn drop(&mut self)
    {
        *self.0.0 = Err(Low(12));
    }
}

#[inline(never)]
fn replaced_by_holder(n: u32) -> Result<u64, Low>
{
    let mut result = insert(n);
    {
        let mut holder = Holder(&mut result);
        let _replace = ReplaceHeld(&mut holder);
    }
    result
}

#[inline(never)]
fn after_holding(n: u32) -> Result<(u64, u64), Low>
{
    let value = replaced_by_holder(n)?; // BREAK: after_holding
    Ok((value, value))
}

/// Handles the error, whose address is not its first argument.
#[inline(never)]
fn reset(n: u32, result: &mut Result<u64, Low>)
{
    *result = Err(Low(n));
}

#[inline(never)]
fn replaced_by_call(n: u32) -> Result<u64, Low>
{
    let mut result = insert(n);
    reset(n, &mut result);
    result
}

#[inline(never)]
fn after_resetting(n: u32) -> Result<(u64, u64), Low>
{
    let value = replaced_by_call(n)?; // BREAK: after_resetting
    Ok((value, value))
}

/// Changes the error and hands it on without `?`.
#[inline(never)]
fn raised(n: u32) -> Result<u64, Low>
{
    let _name = black_box(n.to_string());
    insert(n).map_err(|low| Low(low.0 + 100))
}

#[inline(never)]
fn after_raising(n: u32) -> Result<(u64, u64), Low>
{
    let value = raised(n)?; // BREAK: after_raising
    Ok((value, value))
}

fn cleanups()
{
    let _ = black_box(after_guard(1));
    let _ = black_box(inspected(2));
    let _ = black_box(cleaned(3));
    let _ = black_box(undone(4));
    let _ = black_box(run(undone_later(5)));
    let _ = black_box(checked(6));
    let _ = black_box(unasked(7));
    let _ = black_box(unwrapped(8));
    let _ = black_box(mapped_twice(9));
    let _ = black_box(mapped_once(10));
    let _ = black_box(after_replacing(11));
    let _ = black_box(after_holding(12));
    let _ = black_box(after_raising(13));
    let _ = black_box(after_resetting(14));
}

// ---- Small errors ----

/// An error without a size.
#[derive(Debug)]
pub struct Empty;

#[inline(never)]
fn fail_empty(n: u32) -> Result<u8, Empty>
{
    if black_box(n) > 0 { Err(Empty) } else { Ok(0) }
}

#[inline(never)]
fn empty(n: u32) -> Result<u8, Empty>
{
    let value = fail_empty(n)?; // BREAK: empty
    Ok(value + black_box(1))
}

#[inline(never)]
fn after_empty(n: u32) -> Result<(), Empty>
{
    black_box(empty(n)?); // BREAK: after_empty
    Ok(())
}

#[inline(never)]
fn after_unit(n: u32) -> Result<u8, Empty>
{
    after_empty(n)?; // BREAK: after_unit
    Ok(black_box(1))
}

fn small()
{
    let _ = black_box(after_unit(1));
}

// ---- Large errors ----

/// More than the compiler copies with a few instructions.
#[derive(Debug)]
pub struct Huge(pub [u64; 20]);

#[derive(Debug)]
pub enum Outer
{
    Huge(Huge),
    Other,
}

impl From<Huge> for Outer
{
    fn from(huge: Huge) -> Self
    {
        if huge.0[0] > 1000 { Self::Other } else { Self::Huge(huge) }
    }
}

#[inline(never)]
fn fail_huge(n: u32) -> Result<u32, Huge>
{
    if black_box(n) > 0 { Err(Huge([u64::from(n); 20])) } else { Ok(0) }
}

#[inline(never)]
fn huge(n: u32) -> Result<u32, Outer>
{
    let value = fail_huge(n)?; // BREAK: huge
    Ok(value + black_box(1))
}

#[inline(never)]
fn huge_handed_on(n: u32) -> Result<u32, Outer>
{
    let _name = black_box(n.to_string());
    huge(n)
}

#[inline(never)]
fn huge_through(n: u32) -> Result<u32, Outer>
{
    let value = huge_handed_on(n)?; // BREAK: huge_through
    Ok(value + black_box(1))
}

async fn huge_later(n: u32) -> Result<u32, Outer>
{
    let value = huge_handed_on(n)?; // BREAK: huge_later
    Ok(value + black_box(1))
}

async fn huge_awaited(n: u32) -> Result<u32, Outer>
{
    let value = huge_later(n).await?; // BREAK: huge_awaited
    Ok(value + black_box(1))
}

/// A cleanup with large errors.
#[inline(never)]
fn huge_undone(n: u32) -> Result<u32, Outer>
{
    let value: u32 = { let _ = huge(n); Err(Outer::Huge(Huge([u64::from(n); 20]))) }?; // BREAK: huge_undone
    Ok(value + black_box(1))
}

fn large()
{
    let _ = black_box(huge_through(1));
    let _ = black_box(run(huge_awaited(2)));
    let _ = black_box(huge_undone(3));
}

// ---- Copies of one function ----

#[derive(Debug)]
pub struct Sum(pub u64);

impl From<Low> for Sum
{
    #[inline(never)]
    fn from(low: Low) -> Self
    {
        Self(u64::from(black_box(low.0)))
    }
}

impl From<u64> for Sum
{
    #[inline(never)]
    fn from(number: u64) -> Self
    {
        Self(black_box(number) + 1)
    }
}

#[inline(always)]
fn always_fails(n: u32, first: bool) -> Result<u64, Sum>
{
    if first {
        Err(Low(n))?; // BREAK: unrolled_first
    }
    Err(u64::from(n))? // BREAK: unrolled_second
}

/// Optimized, the loop is gone. Its two rounds follow each other without a choice.
#[inline(never)]
fn unrolled(n: u32)
{
    for round in 0..2 {
        let _ = black_box(always_fails(n + round, round == 0));
    }
}

#[derive(Debug)]
pub enum Report
{
    Words(String),
    Number(u32),
}

impl From<String> for Report
{
    #[inline(never)]
    fn from(words: String) -> Self
    {
        if words.is_empty() { Self::Number(0) } else { Self::Words(words) }
    }
}

#[inline(never)]
fn fail_in_words(n: u32, fails: bool) -> Result<u32, String>
{
    if black_box(fails) { Err(n.to_string()) } else { Ok(n) }
}

/// Inline, and optimized, its two `?` have one end.
#[inline(always)]
fn one_end(n: u32, which: u32) -> Result<u32, Report>
{
    let mut sum = fail_in_words(n, which == 0)?;
    if sum == 99_999 {
        return Ok(sum);
    }
    sum += fail_in_words(n + 1, which == 1)?;
    if sum == 99_999 {
        return Ok(sum);
    }
    Ok(sum)
}

#[inline(never)]
fn inline_ends(n: u32, which: u32) -> u32
{
    let first = match one_end(n, which) {
        Ok(sum) => sum,
        Err(Report::Words(words)) => words.len() as u32,
        Err(Report::Number(number)) => number,
    };
    first + u32::from(one_end(n, which + 1).is_err())
}
";
