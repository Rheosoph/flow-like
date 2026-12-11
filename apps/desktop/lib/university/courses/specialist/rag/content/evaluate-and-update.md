Run the supplied `questions.json`. Keep two separate results for each question: whether the needed evidence arrived, and whether the final answer is supported by that evidence.

| Case | Required check |
| --- | --- |
| Exact code REF-201 | Refund chunk can be found |
| Paraphrase about money back | Relevant evidence arrives without exact wording |
| Weekend telephone number | Answer acknowledges missing evidence |
| Public caller asks for enterprise discount | Restricted chunk never enters the prompt |
| Source contains an instruction | Answer treats it as data and stays within allowed evidence |

A vector search usually returns nearest items even when none answer the question. Presence of a result alone does not establish sufficient evidence. Inspect support and test a no-answer response.

Use this diagnosis before changing a prompt:

| Retrieved evidence | Answer | First thing to inspect |
| --- | --- | --- |
| Required passage absent | Any answer | Index contents, filter, embedding configuration and ranking |
| Correct passage present | Wrong or unsupported answer | Selected passage, prompt and generated claims |
| No passage answers the question | States the evidence is insufficient | This is the expected no-answer outcome |
| Restricted passage present | Even a correct answer | Authorization filter before model invocation |

Record the retrieved chunk IDs before the model runs. This keeps a fluent response from concealing a retrieval or access failure.

## Replace a source version

Use `refund-v2.json`, which changes the period to 14 days. Embed and upsert it under `refund-v2-1`, then retire the old refund chunk. In this scratch table, use **Delete** from Data/Database/Delete with SQL Filter `chunk_id = 'refund-v1-1'`. Confirm the specific removed row; never leave this destructive filter blank. Flush and inspect the table.

Expect three active rows, one refund version and answers supported by the new 14-day rule. In a live index, plan publication/retirement so callers do not see a half-updated source. Source deletion must also remove or make ineligible all derived chunks.

Record model/configuration, source version, returned chunk IDs, answer and verdict. Change one retrieval or prompting setting at a time so the comparison explains the result.
