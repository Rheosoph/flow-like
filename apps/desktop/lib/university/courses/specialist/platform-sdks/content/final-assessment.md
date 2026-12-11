Send `{"request_id":"sdk-final","message":"  MIXED Case  "}`. Expect the same ID and `mixed case`. Verify the result using your client and the corresponding run.

Then test the revoked-key path and confirm there is no new successful Event execution for that request. Record the status/error, without recording the key. If using background invocation, distinguish acceptance from terminal success.

Keep the client file, its dependency versions and a small request/result table locally for your own review. Remove secrets from any shared artifact. University questions check decisions; the live calls and outputs are manually verified against your own deployment.

Use [API Integrations](/learn/course?courseId=course-api-integrations) for requests with ambiguous write outcomes and repeat handling. [Release and Rollback](/learn/course?courseId=course-release-and-rollback) keeps the remote Event contract testable as the implementation changes.
