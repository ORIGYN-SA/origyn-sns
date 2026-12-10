//! ICRC-10: the standards the DEX supports, ICRC-10 and ICRC-21. The method takes no
//! argument, so the cdk decodes none and it needs no decode limit.

use utils::generate_icrc10_supported_standards_query;

generate_icrc10_supported_standards_query!(icrc10, icrc21);
