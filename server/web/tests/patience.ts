/**
 * How long a test waits at most, in milliseconds. What it waits for comes within a fraction of
 * that, but not on a computer that is busy with a hundred other programs: there the tests are run
 * with `PATIENCE=10 npm test`, and what fails then does not fail for the lack of time.
 */
export const patience = (ms: number) => ms * Number(process.env.PATIENCE ?? 1);
