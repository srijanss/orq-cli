// A log file the server could have listed: a `.log` name that is not hidden and holds no path
// separator, exactly the server's own rule. The name is always encoded into the address.
export const LOG_FILE =/^[^./\\][^/\\]*\.log$/;
export const LINE_CURSOR =/^[0-9]{1,12}$/;
// A line an address marks, counted from 1.
export const MARKED_LINE =/^[1-9][0-9]{0,11}$/;

